use std::cell::RefCell;
use std::rc::Rc;

use csv::{Reader, StringRecord};
use lsp_types::Range;
use ruff_text_size::{TextRange, TextSize};

use crate::core::evaluation_utils::DeepFieldEvalWalker;
use crate::core::file_mgr::FileInfo;
use crate::core::symbols::storage::xml::xml_field_symbol::XmlFieldName;
use crate::core::symbols::symbol_keys::CsvFileKey;
use crate::features::goto_utils::{GotoSource, GotoSourceType};
use crate::{
    constants::OYarn,
    core::{
        odoo::SyncOdoo,
        symbols::symbol_keys::{ModuleKey, SymbolKey},
    },
    oyarn,
    threads::SessionInfo,
};

pub struct CsvFieldIter<'a> {
    content: &'a str,
    record: &'a StringRecord,
    field_idx: usize,
    start: usize,
}

impl<'a> CsvFieldIter<'a> {
    pub fn new(record: &'a StringRecord, content: &'a str) -> Option<Self> {
        let byte = record.position()?.byte() as usize;
        let mut start = if byte == 0 && content.starts_with('\u{feff}') { 3 } else { byte };
        // Account for CRLF (\r\n) as line break
        // Lines with CRLF will have an extra byte compared to LF (\n)
        if content.as_bytes().get(start) == Some(&b'\n') {
            start += 1;
        }
        Some(Self { content, record, field_idx: 0, start })
    }

    /// Accounts for outer double quotes in the field length, for positioning purposes.
    /// E.g.: `"abc",def,ghi` in a csv line, the first field has len 5 while the
    /// other two have len 3 each.
    fn field_len(field: &str, data_src: &str, offset: usize) -> usize {
        let mut len = field.len();
        if data_src.as_bytes().get(offset) == Some(&b'"') {
            len += 1;
        }
        if data_src.as_bytes().get(offset + len) == Some(&b'"') {
            len += 1;
        }
        len
    }
}

impl<'a> Iterator for CsvFieldIter<'a> {
    type Item = (usize, usize, &'a str);

    fn next(&mut self) -> Option<Self::Item> {
        let field = self.record.get(self.field_idx)?;
        let end = self.start + Self::field_len(field, self.content, self.start);
        let start = self.start;
        self.start = end + 1;
        self.field_idx += 1;
        Some((start, end, field))
    }
}

/// Each non-empty xml id of a comma separated `/id` cell, with its byte range in `content`.
pub fn split_csv_xml_ids<'a>(field: &'a str, content: &str, cell_start: usize) -> impl Iterator<Item = (&'a str, usize, usize)> {
    // the cell spans its quotes when it carries them, the ids inside it do not
    let value_start = cell_start + usize::from(content.as_bytes().get(cell_start) == Some(&b'"'));
    let mut offset = 0;
    field.split(',').filter_map(move |segment| {
        let start = value_start + offset + segment.len() - segment.trim_start().len();
        offset += segment.len() + 1;
        let xml_id = segment.trim();
        (!xml_id.is_empty()).then_some((xml_id, start, start + xml_id.len()))
    })
}

pub struct CsvRecordIter<'a> {
    content: &'a str,
    records: csv::StringRecordsIter<'a, &'a [u8]>,
    first_record: Option<Result<StringRecord, csv::Error>>,
    // We keep a window of two records, because errors only have position
    // not range. So to give a range for an error we need to know where the next record starts.
    // If the error is on the last record, we give a range until the end of the file.
    second_record: Option<Result<StringRecord, csv::Error>>,
}

impl<'a> CsvRecordIter<'a> {
    pub fn new(renderer: &'a mut csv::Reader<&'a [u8]>, content: &'a str) -> Self {
        let mut records = renderer.records();
        let first_record = records.next();
        let second_record = records.next();
        Self { records, content, first_record, second_record }
    }
}

impl<'a> Iterator for CsvRecordIter<'a> {
    // (start, end, record or error)
    // start and end are byte offsets in the file, used for diagnostics range
    type Item = (u32, u32, Result<StringRecord, csv::Error>);

    fn next(&mut self) -> Option<Self::Item> {
        let record = self.first_record.take()?;
        let mut start = match record {
            Ok(ref rec) => rec.position()?.byte() as u32,
            Err(ref err) => err.position()?.byte() as u32,
        };
        if self.content.as_bytes().get(start as usize) == Some(&b'\n') {
            start += 1;
        }
        let end = match self.second_record {
            Some(Ok(ref rec)) => rec.position()?.byte() as u32,
            Some(Err(ref err)) => err.position()?.byte() as u32,
            None => self.content.len() as u32,
        };
        self.first_record = self.second_record.take();
        self.second_record = self.records.next();
        Some((start, end, record))
    }
}

pub struct CsvAstUtils {}

impl CsvAstUtils {

    pub fn get_symbols(
        session: &mut SessionInfo,
        file_symbol: CsvFileKey,
        csv_reader: &mut Reader<&[u8]>,
        model_name: &OYarn,
        offset: usize,
        content: &str,
    ) -> Vec<GotoSource> {
        let mut results = vec![];
        let module = session.st().find_module(file_symbol);
        let Some(model) = session.sync_odoo.models.get(model_name).cloned() else {return vec![];};
        let Some(main_symbol) = model.borrow().get_main_symbols(session, module).next() else {
            return results;
        };
        let mut headers = vec![];
        if !csv_reader.has_headers() {
            return results;
        }
        let file_info = session.sync_odoo.get_file_mgr().borrow().get_file_info(session.st().file_path(file_symbol.into())).unwrap();
        let Ok(header) = csv_reader.headers() else { return results;};
        for (h_start, end, h) in CsvFieldIter::new(header, content).unwrap() {
            headers.push(oyarn!("{}", h));
            if offset >= h_start && offset <= end {
                let has_quotes = end - h_start - h.len() == 2; // Range is bigger than field length by 2, meaning field is quoted
                let header_elts = h.splitn(2, [':', '/']).collect::<Vec<_>>();
                let mut deep_field_walker = DeepFieldEvalWalker::new(main_symbol.into(), module);
                let symbols =
                    deep_field_walker.get_model_fields(session, main_symbol.into(), header_elts[0]);
                if offset <= h_start + has_quotes as usize + header_elts[0].len() {
                    // Offset is on the field name, not on the relational part
                    for sym in symbols {
                        let substring_end = if header_elts.len() > 1 {
                            // start + field_name + initial quote + 1 to make end inclusive
                            (h_start + header_elts[0].len() + has_quotes as usize + 1) as u32
                        } else {
                            end as u32
                        };
                        results.push(GotoSource {
                            source: GotoSourceType::SymbolKey(sym),
                            origin_selection_range: Some(Range {
                                start: file_info
                                    .borrow()
                                    .offset_to_position(h_start as u32, session.sync_odoo.encoding),
                                end: file_info
                                    .borrow()
                                    .offset_to_position(substring_end, session.sync_odoo.encoding),
                            }),
                        })
                    }
                } else {
                    // Offset is on the relational part
                    let next_base = deep_field_walker.get_model_symbol(session);
                    let Some(relational_field) = header_elts.get(1) else {
                        return results;
                    };
                    let Some(next_base) = next_base else {
                        return results;
                    };
                    let sub_symbols =
                        deep_field_walker.get_model_fields(session, next_base, relational_field);
                    for sym in sub_symbols {
                        // start + quotes + field name + separator
                        let substring_start =
                            (h_start + header_elts[0].len() + has_quotes as usize + 1) as u32;
                        results.push(GotoSource {
                            source: GotoSourceType::SymbolKey(sym),
                            origin_selection_range: Some(Range {
                                start: file_info.borrow().offset_to_position(
                                    substring_start,
                                    session.sync_odoo.encoding,
                                ),
                                end: file_info
                                    .borrow()
                                    .offset_to_position(end as u32, session.sync_odoo.encoding),
                            }),
                        })
                    }
                }
            }
        }
        if headers.contains(&oyarn!("id")) {
            for record in csv_reader.records().filter_map(Result::ok) {
                CsvAstUtils::get_symbols_in_record(
                    session,
                    offset,
                    &headers,
                    &record,
                    &mut results,
                    file_symbol,
                    main_symbol.into(),
                    module,
                    content,
                    &file_info,
                );
            }
        }
        results
    }

    fn get_symbols_in_record(
        session: &mut SessionInfo,
        offset: usize,
        headers: &[OYarn],
        record: &StringRecord,
        results: &mut Vec<GotoSource>,
        csv_symbol: CsvFileKey,
        main_symbol: SymbolKey,
        module: Option<ModuleKey>,
        content: &str,
        file_info: &Rc<RefCell<FileInfo>>,
    ) {
        let Some(field_iter) = CsvFieldIter::new(record, content) else { return; };
        //Search for selected field
        let Some((idx, (start, end, field))) = field_iter
            .enumerate()
            .find(|(_, (start, end, _))| *start <= offset && *end >= offset)
        else { return; };
        let field_data = oyarn!("{}", field);
        if headers.len() <= idx {
            return;
        }
        let field_elts = headers.get(idx).unwrap().splitn(2, [':', '/']).collect::<Vec<_>>();
        let field_name = field_elts[0];
        let field_range = TextRange::new(TextSize::new(start as u32), TextSize::new(end as u32));
        let relational_field = field_elts.get(1);
        //if the selected field is "id", return the xml_id record with the same id from the same csv file
        if field_name == "id" {
            for data in session.st()[csv_symbol].data_symbols().iter() {
                if let Some(record_key) = data.as_xml_record_key() {
                    let record = &session.st()[record_key];
                    let Some(record_xml_id) = &record.xml_id else {continue;};
                    if record.range.contains_range(field_range) && field_data == *record_xml_id
                        && let Some(xml_id) = record.fields().get(XmlFieldName::Id.as_str())
                    {
                        results.push(GotoSource {
                            source: GotoSourceType::SymbolKey((*xml_id).into()),
                            origin_selection_range: None,
                        });
                        break;
                    }
                }
            }
        //in case of relational field, return the field in the related model
        } else if let Some(&relational_field) = relational_field
        && relational_field == XmlFieldName::Id.as_str()  // Only id because we will only look for xml_ids
        {
            // 1. find relational field in current model
            let mut deep_field_walker = DeepFieldEvalWalker::new(main_symbol, module);
            let _ = deep_field_walker.get_model_fields(session, main_symbol, field_name);
            let Some(_) = deep_field_walker.get_model_symbol(session) else {
                return;
            };
            let Some((xml_id, id_start, id_end)) = split_csv_xml_ids(field, content, start)
                .find(|(_, id_start, id_end)| offset >= *id_start && offset <= *id_end)
            else {
                return;
            };
            let id_range = Range {
                start: file_info.borrow().offset_to_position(id_start as u32, session.sync_odoo.encoding),
                end: file_info.borrow().offset_to_position(id_end as u32, session.sync_odoo.encoding),
            };
            // We found the relational model referred to, we can lookup the xml_id now
            results.extend(
                SyncOdoo::get_xml_ids(
                    session,
                    csv_symbol.into(),
                    xml_id,
                    &std::ops::Range::default(), //we don't care about range as it's used only for diagnostic
                    &mut vec![],
                )
                .iter_valid(session.st())
                .map(|xml_id| GotoSource {
                    source: GotoSourceType::SymbolKey(xml_id.into()),
                    origin_selection_range: Some(id_range),
                }),
            );
        }
    }
}
