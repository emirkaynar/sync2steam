use std::{collections::BTreeSet, io, str};

use crate::invalid;

pub struct Shortcut {
    pub app_id: u32,
    pub name: String,
}

pub(crate) const MAX_VDF: usize = 16 * 1024 * 1024;
const MAX_FIELDS: usize = 100_000;

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Document {
    pub(crate) root: String,
    pub(crate) records: Vec<Field>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Field {
    pub(crate) key: String,
    pub(crate) value: Value,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Value {
    Object(Vec<Field>),
    Text(String),
    Int(u32),
}

impl Document {
    pub(crate) fn read(bytes: Option<&[u8]>) -> io::Result<Self> {
        let Some(bytes) = bytes else {
            return Ok(Self {
                root: "shortcuts".into(),
                records: Vec::new(),
            });
        };
        if bytes.len() > MAX_VDF {
            return Err(invalid("shortcut document exceeds the size limit"));
        }
        let mut reader = Reader { bytes, count: 0 };
        if reader.byte()? != 0 {
            return Err(invalid("expected binary shortcuts root"));
        }
        let root = reader.string()?.to_owned();
        if !root.eq_ignore_ascii_case("shortcuts") {
            return Err(invalid("expected binary shortcuts root"));
        }
        let records = reader.object(0)?;
        if reader.byte()? != 8 || !reader.bytes.is_empty() {
            return Err(invalid("invalid end of shortcuts document"));
        }
        let mut indices = BTreeSet::new();
        let mut app_ids = BTreeSet::new();
        for record in &records {
            if !indices.insert(index(&record.key)?) {
                return Err(invalid("duplicate shortcut record index"));
            }
            let fields = record.fields()?;
            let id = app_id(fields)?;
            if !app_ids.insert(id) {
                return Err(invalid("duplicate shortcut app ID"));
            }
            title(fields)?;
            for key in ["exe", "StartDir", "LaunchOptions", "icon"] {
                find(fields, key).map(Field::text).transpose()?;
            }
            tags(fields)?;
        }
        Ok(Self { root, records })
    }

    pub(crate) fn encode(&self) -> io::Result<Vec<u8>> {
        let mut bytes = Vec::new();
        Field::new(&self.root, Value::Object(self.records.clone())).write(&mut bytes);
        bytes.push(8);
        if Self::read(Some(&bytes))? != *self {
            return Err(invalid("staged shortcuts failed round-trip verification"));
        }
        Ok(bytes)
    }

    pub(crate) fn list(&self) -> io::Result<Vec<Shortcut>> {
        self.records
            .iter()
            .map(|record| {
                let fields = record.fields()?;
                Ok(Shortcut {
                    app_id: app_id(fields)?,
                    name: title(fields)?.into(),
                })
            })
            .collect()
    }

    #[cfg(test)]
    pub(crate) fn record(&self, id: u32) -> io::Result<Option<usize>> {
        for (position, record) in self.records.iter().enumerate() {
            if app_id(record.fields()?)? == id {
                return Ok(Some(position));
            }
        }
        Ok(None)
    }

    pub(crate) fn add(&mut self, fields: Vec<Field>) -> io::Result<()> {
        let used = self
            .records
            .iter()
            .map(|f| index(&f.key))
            .collect::<io::Result<BTreeSet<_>>>()?;
        let next = free_index(&used)?;
        self.records
            .push(Field::new(&next.to_string(), Value::Object(fields)));
        Ok(())
    }
}

impl Field {
    pub(crate) fn new(key: &str, value: Value) -> Self {
        Self {
            key: key.into(),
            value,
        }
    }

    pub(crate) fn fields(&self) -> io::Result<&[Field]> {
        match &self.value {
            Value::Object(fields) => Ok(fields),
            _ => Err(invalid("expected a VDF object")),
        }
    }

    pub(crate) fn text(&self) -> io::Result<&str> {
        match &self.value {
            Value::Text(text) => Ok(text),
            _ => Err(invalid("expected VDF text")),
        }
    }

    fn write(&self, bytes: &mut Vec<u8>) {
        let kind = match self.value {
            Value::Object(_) => 0,
            Value::Text(_) => 1,
            Value::Int(_) => 2,
        };
        bytes.push(kind);
        bytes.extend(self.key.as_bytes());
        bytes.push(0);
        match &self.value {
            Value::Object(fields) => {
                for field in fields {
                    field.write(bytes);
                }
                bytes.push(8);
            }
            Value::Text(text) => {
                bytes.extend(text.as_bytes());
                bytes.push(0);
            }
            Value::Int(number) => bytes.extend(number.to_le_bytes()),
        }
    }
}

pub(crate) fn find<'a>(fields: &'a [Field], key: &str) -> Option<&'a Field> {
    fields
        .iter()
        .find(|field| field.key.eq_ignore_ascii_case(key))
}

pub(crate) fn text<'a>(fields: &'a [Field], key: &str) -> io::Result<Option<&'a str>> {
    find(fields, key).map(Field::text).transpose()
}

pub(crate) fn set(fields: &mut Vec<Field>, key: &str, value: Value) {
    if let Some(field) = fields
        .iter_mut()
        .find(|field| field.key.eq_ignore_ascii_case(key))
    {
        field.value = value;
    } else {
        fields.push(Field::new(key, value));
    }
}

pub(crate) fn tags(fields: &[Field]) -> io::Result<&[Field]> {
    let Some(field) = find(fields, "tags") else {
        return Ok(&[]);
    };
    let tags = field.fields()?;
    let mut indices = BTreeSet::new();
    for field in tags {
        if !indices.insert(index(&field.key)?) {
            return Err(invalid("invalid duplicate shortcut tag index"));
        }
        field.text()?;
    }
    Ok(tags)
}

pub(crate) fn app_id(fields: &[Field]) -> io::Result<u32> {
    match find(fields, "appid").map(|field| &field.value) {
        Some(Value::Int(id)) => Ok(*id),
        _ => Err(invalid("shortcut is missing a valid app ID")),
    }
}

pub(crate) fn title(fields: &[Field]) -> io::Result<&str> {
    text(fields, "AppName")?.ok_or_else(|| invalid("shortcut is missing a title"))
}

fn index(key: &str) -> io::Result<u32> {
    if key.is_empty() || !key.bytes().all(|byte| byte.is_ascii_digit()) {
        return Err(invalid("invalid numeric shortcut index"));
    }
    key.parse()
        .map_err(|_| invalid("invalid numeric shortcut index"))
}

pub(crate) fn free_index(indices: &BTreeSet<u32>) -> io::Result<u32> {
    (0..=u32::try_from(indices.len()).map_err(|_| invalid("too many shortcut indices"))?)
        .find(|index| !indices.contains(index))
        .ok_or_else(|| invalid("shortcut index space exhausted"))
}

pub(crate) fn append_tag(fields: &mut Vec<Field>, tag: &str) -> io::Result<()> {
    let mut tags = tags(fields)?.to_vec();
    let used = tags
        .iter()
        .map(|field| index(&field.key))
        .collect::<io::Result<BTreeSet<_>>>()?;
    let key = free_index(&used)?.to_string();
    tags.push(Field::new(&key, Value::Text(tag.into())));
    set(fields, "tags", Value::Object(tags));
    Ok(())
}

struct Reader<'a> {
    bytes: &'a [u8],
    count: usize,
}

impl<'a> Reader<'a> {
    fn byte(&mut self) -> io::Result<u8> {
        let (value, rest) = self
            .bytes
            .split_first()
            .ok_or_else(|| invalid("truncated VDF"))?;
        self.bytes = rest;
        Ok(*value)
    }

    fn string(&mut self) -> io::Result<&'a str> {
        let end = self
            .bytes
            .iter()
            .position(|&byte| byte == 0)
            .ok_or_else(|| invalid("unterminated VDF string"))?;
        let value =
            str::from_utf8(&self.bytes[..end]).map_err(|_| invalid("invalid UTF-8 in VDF"))?;
        self.bytes = &self.bytes[end + 1..];
        Ok(value)
    }

    fn integer(&mut self) -> io::Result<u32> {
        let (bytes, rest) = self
            .bytes
            .split_first_chunk::<4>()
            .ok_or_else(|| invalid("truncated VDF integer"))?;
        self.bytes = rest;
        Ok(u32::from_le_bytes(*bytes))
    }

    fn object(&mut self, depth: usize) -> io::Result<Vec<Field>> {
        if depth >= 32 {
            return Err(invalid("unsupported VDF nesting"));
        }
        let mut fields = Vec::new();
        let mut keys = BTreeSet::new();
        loop {
            let kind = self.byte()?;
            if kind == 8 {
                return Ok(fields);
            }
            self.count += 1;
            if self.count > MAX_FIELDS {
                return Err(invalid("shortcut document has too many fields"));
            }
            let key = self.string()?;
            if !keys.insert(key.to_ascii_lowercase()) {
                return Err(invalid("duplicate or conflicting shortcut field"));
            }
            let value = match kind {
                0 => Value::Object(self.object(depth + 1)?),
                1 => Value::Text(self.string()?.to_owned()),
                2 => Value::Int(self.integer()?),
                _ => return Err(invalid("unsupported binary VDF field type")),
            };
            fields.push(Field::new(key, value));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trips_unsigned_ids_casing_order_and_unknown_fields() {
        let bytes = b"\0ShortCuts\0\x00007\0\x02appid\0\x04\x03\x02\xf1\x01appName\0h\xc3\xa9\0\0Future\0\x01newField\0hello\0\x08\x08\x08\x08";
        let doc = Document::read(Some(bytes)).unwrap();
        assert_eq!(doc.list().unwrap()[0].app_id, 0xf102_0304);
        assert_eq!(doc.encode().unwrap(), bytes);
    }

    #[test]
    fn malformed_or_ambiguous_payloads_are_never_treated_as_missing() {
        assert!(Document::read(Some(&[])).is_err());
        assert!(Document::read(Some(b"\0shortcuts\0\x08")).is_err());
        let duplicate = b"\0shortcuts\0\x000\0\x02appid\0\0\0\0\x80\x01AppName\0a\0\x01EXE\0a\0\x01exe\0b\0\x08\x08\x08";
        assert!(Document::read(Some(duplicate)).is_err());
        let unfamiliar =
            b"\0shortcuts\0\x000\0\x02appid\0\0\0\0\x80\x01AppName\0a\0\x03future\0\x08\x08\x08";
        assert!(Document::read(Some(unfamiliar)).is_err());
    }
}
