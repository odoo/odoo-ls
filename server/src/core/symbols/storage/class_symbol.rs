use crate::core::symbols::symbol_mgr::NarrowingTable;
use ruff_text_size::{TextRange, TextSize};
use crate::core::symbols::storage::FileContentParent;
use crate::utils::{HashMap, HashSet};
use std::cell::RefCell;

use crate::constants::OYarn;
use crate::core::file_mgr::NoqaInfo;
use crate::core::model::ModelData;
use crate::oyarn;
use crate::core::symbols::symbol_keys::{ClassKey, SymbolKey, Wk};
use crate::threads::SessionInfo;

use super::symbol_mgr::{SectionRange, SymbolMgr};


#[derive(Debug, Clone)]
pub struct ClassSymbol {
    pub name: OYarn,
    pub is_external: bool,
    pub doc_string: Option<String>,
    pub bases: Vec<Wk<ClassKey>>,
    pub range: TextRange,
    pub body_range: TextRange,
    pub _model: Option<ModelData>,
    pub noqas: NoqaInfo,
    pub(crate) _is_field_class: RefCell<Option<bool>>, //cache, do not call directly, use is_field_class() method instead

    //Trait SymbolMgr
    pub sections: Vec<SectionRange>,

    // parent / child symbols
    parent: FileContentParent,
    //--- Body symbols
    pub(super) symbols: HashMap<OYarn, HashMap<u32, Vec<SymbolKey>>>,
    pub(super) narrowings: NarrowingTable,
}

impl ClassSymbol {

    pub fn new(name: &str, parent: FileContentParent, range: TextRange, body_start: TextSize, is_external: bool) -> Self {
        let mut res = Self {
            name: oyarn!("{}", name),
            is_external,
            parent,
            range,
            body_range: TextRange::new(body_start, range.end()),
            doc_string: None,
            sections: vec![],
            symbols: HashMap::default(),
            narrowings: NarrowingTable::default(),
            bases: vec![],
            _model: None,
            noqas: NoqaInfo::None,
            _is_field_class: RefCell::new(None),
        };
        res._init_symbol_mgr();
        res
    }

    pub fn inherits(session: &mut SessionInfo, class_key: ClassKey, base: ClassKey, checked: &mut Option<HashSet<ClassKey>>) -> bool {
        if checked.is_none() {
            *checked = Some(HashSet::default());
        }
        let bases: Vec<_> = session.st()[class_key].bases.iter().filter_map(|w| w.upgrade(session.st())).collect();
        for b in bases {
            if b == base {
                return true;
            }
            let checked_mut = checked.as_mut().unwrap();
            if checked_mut.contains(&b) {
                continue;
            }
            checked_mut.insert(b);
            if ClassSymbol::inherits(session, b, base, checked) {
                return true;
            }
        }
        if let (Some(self_model), Some(base_model)) = (
            session.st()[class_key]._model.as_ref().and_then(|model_data|
                session.model_mgr().get_model(&model_data.name)
            ),
            session.st()[base]._model.as_ref().and_then(|model_data|
                session.model_mgr().get_model_key(&model_data.name)
            ))
            && self_model.inherits_from(session, base_model) {
                return true;
            }
        false
    }

    pub fn parent(&self) -> FileContentParent {
        self.parent
    }
}
