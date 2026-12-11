use std::ops::Range;

/// A comma-separated item of an order string, e.g. ` partner_id desc nulls last`.
/// Odoo 17 and later read it as `field[.property][:func] [asc|desc] [nulls first|nulls last]`,
/// case ignored. `:func` is not handled: `name:month` is read as the field `name:month`.
/// Indexes are byte indexes in the value of the order string, not in the file.
pub struct OrderItem<'a> {
    /// The item as written, spaces included
    pub text: &'a str,
    pub start: usize,
}

impl<'a> OrderItem<'a> {
    /// Returns the items of `order`, split at each comma, e.g. `name desc` and ` id` for
    /// `"name desc, id"`. Empty items are kept.
    pub fn split_order(order: &str) -> impl Iterator<Item = OrderItem<'_>> {
        let mut start = 0;
        order.split(',').map(move |text| {
            let item = OrderItem { text, start };
            start += text.len() + 1;
            item
        })
    }

    pub fn end(&self) -> usize {
        self.start + self.text.len()
    }

    /// Returns true if `cursor` is in the item or at one of its ends, e.g. right before the comma.
    pub fn contains_cursor(&self, cursor: usize) -> bool {
        (self.start..=self.end()).contains(&cursor)
    }

    /// Returns the field of the item, its first word up to the `.`, e.g. `partner_id` in
    /// `partner_id.id desc`. Returns `None` for a blank item, or when the word starts with `.`.
    pub fn field(&self) -> Option<(&'a str, Range<usize>)> {
        let (word, range) = self.first_word()?;
        let field = word.split('.').next().filter(|field| !field.is_empty())?;
        Some((field, range.start..range.start + field.len()))
    }

    /// Returns the property after the `.` of the first word, e.g. `id` in `partner_id.id`. Returns
    /// `None` when there is no field before the `.` or nothing after it.
    pub fn property(&self) -> Option<(&'a str, Range<usize>)> {
        let (word, range) = self.first_word()?;
        let (field, property) = word.split_once('.')?;
        if field.is_empty() || property.is_empty() {
            return None;
        }
        Some((property, range.end - property.len()..range.end))
    }

    /// Returns the words after the field, e.g. `desc`, `nulls` and `last`. They can be wrong
    /// keywords, e.g. `dsc`.
    pub fn keywords(&self) -> Vec<(&'a str, Range<usize>)> {
        self.words().skip(1).collect()
    }

    /// Returns the keywords allowed after the keywords `previous` of an item, in lower case. A
    /// direction comes first, then `nulls`, then `first` or `last`. `previous` is compared
    /// case-insensitively, as Odoo does.
    pub fn next_keywords(previous: &[&str]) -> &'static [&'static str] {
        let is = |word: &str, keyword: &str| word.eq_ignore_ascii_case(keyword);
        let is_direction = |word: &str| is(word, "asc") || is(word, "desc");
        match previous {
            [] => &["asc", "desc", "nulls"],
            [direction] if is_direction(direction) => &["nulls"],
            [nulls] if is(nulls, "nulls") => &["first", "last"],
            [direction, nulls] if is_direction(direction) && is(nulls, "nulls") => {
                &["first", "last"]
            }
            _ => &[],
        }
    }

    pub fn first_word(&self) -> Option<(&'a str, Range<usize>)> {
        self.words().next()
    }

    fn words(&self) -> impl Iterator<Item = (&'a str, Range<usize>)> {
        let mut end = 0;
        self.text.split_whitespace().map(move |word| {
            let rest = &self.text[end..];
            let start = end + rest.len() - rest.trim_start().len();
            end = start + word.len();
            (word, self.start + start..self.start + end)
        })
    }
}
