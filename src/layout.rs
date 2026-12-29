// SPDX-License-Identifier: MPL-2.0
//! Optional fixed-width binary contracts. Compile once on project load.
//! Validation performs no allocation and never constructs JSON on a game tick.
pub(crate) mod generate;
use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    collections::BTreeSet,
    io::{self, Read},
    path::Path,
};

#[derive(Clone, Copy, Deserialize, Serialize)]
#[serde(rename_all = "lowercase")]
enum Kind {
    U8,
    I8,
    U16,
    I16,
    U32,
    I32,
}
impl Kind {
    fn width(self) -> usize {
        match self {
            Self::U8 | Self::I8 => 1,
            Self::U16 | Self::I16 => 2,
            Self::U32 | Self::I32 => 4,
        }
    }
    fn limits(self) -> (i64, i64) {
        let n = 1i64 << (8 * self.width());
        if matches!(self, Self::U8 | Self::U16 | Self::U32) {
            (0, n - 1)
        } else {
            (-n / 2, n / 2 - 1)
        }
    }
    fn read(self, bytes: &[u8]) -> i64 {
        match self {
            Self::U8 => bytes[0].into(),
            Self::I8 => (bytes[0] as i8).into(),
            Self::U16 => u16::from_le_bytes(bytes.try_into().unwrap()).into(),
            Self::I16 => i16::from_le_bytes(bytes.try_into().unwrap()).into(),
            Self::U32 => u32::from_le_bytes(bytes.try_into().unwrap()).into(),
            Self::I32 => i32::from_le_bytes(bytes.try_into().unwrap()).into(),
        }
    }
}
// An omitted property has a default. Explicit nulls are not in the manifest schema.
fn present<'de, T: Deserialize<'de>, D: serde::Deserializer<'de>>(
    d: D,
) -> Result<Option<T>, D::Error> {
    T::deserialize(d).map(Some)
}
fn nonempty<'de, D: serde::Deserializer<'de>>(d: D) -> Result<Vec<Field>, D::Error> {
    let fields = Vec::deserialize(d)?;
    if fields.is_empty() {
        return Err(serde::de::Error::custom("repeat needs at least one field"));
    }
    Ok(fields)
}
fn positive<'de, D: serde::Deserializer<'de>>(d: D) -> Result<u16, D::Error> {
    std::num::NonZeroU16::deserialize(d).map(std::num::NonZeroU16::get)
}

fn once() -> u16 {
    1
}
#[derive(Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Field {
    name: String,
    #[serde(rename = "type")]
    kind: Kind,
    #[serde(default = "once")]
    count: u16,
    // Authoring metadata only. The resolved count already binds the contract.
    #[serde(
        default,
        rename = "perSeat",
        skip_serializing,
        deserialize_with = "present"
    )]
    per_seat: Option<u16>,
    #[serde(default, deserialize_with = "present")]
    min: Option<i64>,
    #[serde(default, deserialize_with = "present")]
    max: Option<i64>,
    #[serde(skip_deserializing)]
    offset: usize,
    #[serde(skip)]
    constrained: bool,
}
fn compile(fields: &mut [Field], limit: usize) -> Result<usize> {
    let mut seen = BTreeSet::new();
    let mut size = 0;
    for f in fields {
        let name = &f.name;
        ensure!(
            (1..=48).contains(&name.len())
                && name.as_bytes()[0].is_ascii_alphabetic()
                && name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_')
                && !matches!(name.as_str(), "rows" | "constructor" | "prototype")
                && seen.insert(name.as_str()),
            "invalid or duplicate field {name}"
        );
        f.offset = size;
        size += usize::from(f.count) * f.kind.width();
        ensure!(
            f.count > 0 && size <= limit,
            "invalid count or layout too large at {name}"
        );
        let (low, high) = f.kind.limits();
        let min = *f.min.get_or_insert(low);
        let max = *f.max.get_or_insert(high);
        ensure!(
            low <= min && min <= max && max <= high,
            "invalid range for {name}"
        );
        f.constrained = low != min || max != high;
    }
    Ok(size)
}

#[derive(Clone, Deserialize, Serialize, Default)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct Record {
    fields: Vec<Field>,
    #[serde(default, deserialize_with = "nonempty")]
    repeat: Vec<Field>,
    #[serde(default, deserialize_with = "positive")]
    max_rows: u16,
    #[serde(skip_deserializing)]
    fixed_bytes: usize,
    #[serde(skip_deserializing)]
    row_bytes: usize,
}
impl Record {
    pub(crate) fn field_bytes<'a>(&self, name: &str, view: &'a [u8]) -> Result<&'a [u8]> {
        let f = self
            .fields
            .iter()
            .find(|f| f.name == name)
            .context("unknown fixed view field")?;
        view.get(f.offset..f.offset + f.kind.width() * usize::from(f.count))
            .context("short private field")
    }
    pub(crate) fn scalar(&self, name: &str, view: &[u8]) -> Result<i64> {
        let f = self
            .fields
            .iter()
            .find(|f| f.name == name && f.count == 1)
            .context("expected a scalar view field")?;
        Ok(f.kind.read(self.field_bytes(name, view)?))
    }
    pub(crate) fn fps_view(&self) -> bool {
        self.fields
            .iter()
            .take(4)
            .map(|f| f.name.as_str())
            .eq(["players", "lives", "mode", "result"])
    }
    pub(crate) fn loadout(&self) -> bool {
        self.fields
            .iter()
            .map(|f| f.name.as_str())
            .take(5)
            .eq(["owner", "weapon", "ammo", "jump", "control"])
    }
    /// Produce a valid boundary input without consulting a game scenario.
    pub(crate) fn sample(&self, alternate: bool) -> Vec<u8> {
        let mut out = Vec::new();
        let rows = if alternate {
            self.repeat.as_slice()
        } else {
            &[]
        };
        for field in self.fields.iter().chain(rows) {
            let (min, max) = (field.min.unwrap(), field.max.unwrap());
            let zero = 0i64.clamp(min, max);
            let value = if !alternate {
                zero
            } else if zero < max {
                zero + 1
            } else {
                (zero - 1).max(min)
            };
            for _ in 0..field.count {
                out.extend(&value.to_le_bytes()[..field.kind.width()]);
            }
        }
        out
    }

    pub(crate) fn fps_input(&self) -> bool {
        self.has_fixed_width(3)
            && matches!(&self.fields[..], [buttons, life]
            if buttons.name == "buttons" && life.name == "life" &&
            matches!(buttons.kind,Kind::U8) && matches!(life.kind,Kind::U16))
    }

    pub(crate) fn has_fixed_width(&self, bytes: usize) -> bool {
        self.fixed_bytes == bytes && self.row_bytes == 0
    }

    fn compile(&mut self, limit: usize) -> Result<()> {
        self.fixed_bytes = compile(&mut self.fields, limit)?;
        self.row_bytes = compile(&mut self.repeat, limit)?;
        ensure!(
            self.fixed_bytes > 0,
            "a layout needs at least one fixed field"
        );
        ensure!(
            (self.row_bytes == 0) == (self.max_rows == 0),
            "repeat and positive maxRows must be supplied together"
        );
        ensure!(
            self.fixed_bytes + self.row_bytes * usize::from(self.max_rows) <= limit,
            "layout exceeds {limit} bytes"
        );
        Ok(())
    }
    fn check_row(fields: &[Field], data: &[u8]) -> Result<()> {
        for f in fields.iter().filter(|f| f.constrained) {
            let width = f.kind.width();
            let end = f.offset + usize::from(f.count) * width;
            for bytes in data[f.offset..end].chunks_exact(width) {
                let value = f.kind.read(bytes);
                ensure!(
                    value >= f.min.unwrap() && value <= f.max.unwrap(),
                    "field {} outside allowed range",
                    f.name
                );
            }
        }
        Ok(())
    }
    pub fn check(&self, data: &[u8]) -> Result<()> {
        let tail = data
            .get(self.fixed_bytes..)
            .context("message shorter than fixed layout")?;
        if !tail.is_empty() {
            ensure!(
                self.row_bytes > 0
                    && tail.len().is_multiple_of(self.row_bytes)
                    && tail.len() / self.row_bytes <= usize::from(self.max_rows),
                "invalid repeated record length"
            );
            for row in tail.chunks_exact(self.row_bytes) {
                Self::check_row(&self.repeat, row)?;
            }
        }
        Self::check_row(&self.fields, data)
    }
    fn pack_row(bytes: &mut Vec<u8>, fields: &[Field], object: &Value, extra: usize) -> Result<()> {
        let map = object.as_object().context("expected JSON object")?;
        ensure!(
            map.len() == fields.len() + extra,
            "missing or unknown field"
        );
        for f in fields {
            let value = map
                .get(&f.name)
                .with_context(|| format!("missing {}", f.name))?;
            let values = if f.count == 1 {
                std::slice::from_ref(value)
            } else {
                value.as_array().context("expected fixed array")?.as_slice()
            };
            ensure!(
                values.len() == usize::from(f.count),
                "wrong count for {}",
                f.name
            );
            for v in values {
                let v = v.as_i64().context("expected integer")?;
                ensure!(
                    v >= f.min.unwrap() && v <= f.max.unwrap(),
                    "field {} outside allowed range",
                    f.name
                );
                bytes.extend_from_slice(&v.to_le_bytes()[..f.kind.width()]);
            }
        }
        Ok(())
    }
    fn pack(&self, object: &Value) -> Result<Vec<u8>> {
        let mut bytes = Vec::new();
        Self::pack_row(
            &mut bytes,
            &self.fields,
            object,
            usize::from(self.row_bytes > 0),
        )?;
        if self.row_bytes > 0 {
            let rows = object["rows"].as_array().context("expected rows array")?;
            ensure!(rows.len() <= usize::from(self.max_rows), "too many rows");
            for row in rows {
                Self::pack_row(&mut bytes, &self.repeat, row, 0)?;
            }
        }
        self.check(&bytes)?;
        Ok(bytes)
    }
    fn unpack_row(fields: &[Field], data: &[u8]) -> Value {
        let mut result = json!({});
        for f in fields {
            let width = f.kind.width();
            let end = f.offset + usize::from(f.count) * width;
            let mut values = data[f.offset..end]
                .chunks_exact(width)
                .map(|d| json!(f.kind.read(d)));
            result[&f.name] = if f.count == 1 {
                values.next().unwrap()
            } else {
                Value::Array(values.collect())
            };
        }
        result
    }
    fn unpack(&self, bytes: &[u8]) -> Result<Value> {
        self.check(bytes)?;
        let mut object = Self::unpack_row(&self.fields, bytes);
        if self.row_bytes > 0 {
            object["rows"] = Value::Array(
                bytes[self.fixed_bytes..]
                    .chunks_exact(self.row_bytes)
                    .map(|row| Self::unpack_row(&self.repeat, row))
                    .collect(),
            );
        }
        Ok(object)
    }
}

// Only read fields from the validated private view for this recipient.
// Resolve names once. No schema walks, strings or JSON in the tick loop.
#[derive(Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct Condition {
    field: String,
    #[serde(
        default,
        deserialize_with = "present",
        skip_serializing_if = "Option::is_none"
    )]
    equals: Option<i64>,
    #[serde(
        default,
        deserialize_with = "present",
        skip_serializing_if = "Option::is_none"
    )]
    not_equals: Option<i64>,
    #[serde(skip)]
    source: Option<(usize, Kind)>,
}

#[derive(Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct IdleSnapshots {
    every_ticks: u8,
    when_any: Vec<Condition>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Delivery {
    Normal,
    Protected,
    Skip,
}

impl Condition {
    fn compile(&mut self, view: &Record) -> Result<()> {
        let name = &self.field;
        let field = view
            .fields
            .iter()
            .find(|f| f.name == *name)
            .with_context(|| format!("snapshot rule needs a fixed view field named {name}"))?;
        ensure!(
            field.count == 1,
            "snapshot rule requires a scalar field at {name}"
        );
        let Some(value) = self.equals.xor(self.not_equals) else {
            anyhow::bail!("snapshot rule requires exactly one of equals or notEquals at {name}");
        };
        ensure!(
            (field.min.unwrap()..=field.max.unwrap()).contains(&value),
            "snapshot rule comparison outside view range at {name}"
        );
        self.source = Some((field.offset, field.kind));

        Ok(())
    }
    fn matches(&self, bytes: &[u8]) -> bool {
        let (offset, kind) = self.source.expect("compiled condition");
        let value = kind.read(&bytes[offset..offset + kind.width()]);
        match self.equals {
            Some(expected) => value == expected,
            None => self.not_equals != Some(value),
        }
    }
}

impl IdleSnapshots {
    fn compile(&mut self, view: &Record, protocol: u8, hz: u8) -> Result<()> {
        ensure!(protocol == 2, "idleSnapshots requires protocol 2");
        ensure!(
            (2..=hz).contains(&self.every_ticks),
            "idleSnapshots.everyTicks must be 2..tickHz"
        );
        ensure!(
            (1..=8).contains(&self.when_any.len()),
            "idleSnapshots.whenAny requires 1..8 conditions"
        );
        let mut seen = BTreeSet::new();
        for condition in &mut self.when_any {
            condition.compile(view)?;
            let name = &condition.field;
            ensure!(seen.insert(name), "duplicate idleSnapshots field {name}");
        }
        Ok(())
    }

    pub fn delivery(&self, seat: usize, tick: u32, ack: bool, old: &[u8], new: &[u8]) -> Delivery {
        let mut idle = false;
        let mut changed = old.len() != new.len();
        for test in &self.when_any {
            let (offset, kind) = test.source.expect("compiled snapshot condition");
            let range = offset..offset + kind.width();
            let bytes = &new[range.clone()];
            let Some(previous) = old.get(range) else {
                return Delivery::Protected;
            };
            // A result can change while HP stays zero. Conversely, changing
            // health or row counts during active play must not alter delivery.
            let now = test.matches(new);
            if previous != bytes {
                if now || test.matches(old) {
                    return Delivery::Protected;
                }
                changed = true;
            }
            idle |= now;
        }
        if !idle {
            return Delivery::Normal;
        }
        let period = u32::from(self.every_ticks);
        if ack || changed || tick % period == seat as u32 % period {
            Delivery::Protected
        } else {
            Delivery::Skip
        }
    }
}

#[derive(Default, Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Layout {
    #[serde(default, deserialize_with = "present")]
    pub input: Option<Record>,
    #[serde(default, deserialize_with = "present")]
    pub view: Option<Record>,
    #[serde(
        default,
        rename = "idleSnapshots",
        deserialize_with = "present",
        skip_serializing_if = "Option::is_none"
    )]
    pub idle: Option<IdleSnapshots>,
    #[serde(
        default,
        rename = "finishWhen",
        deserialize_with = "present",
        skip_serializing_if = "Option::is_none"
    )]
    pub finish: Option<Condition>,
}
impl Layout {
    pub fn check_capacity(&self, seats: u8) -> Result<()> {
        for record in self.input.iter().chain(&self.view) {
            for field in record.fields.iter().chain(&record.repeat) {
                if let Some(stride) = field.per_seat {
                    ensure!(
                        stride > 0 && stride.checked_mul(u16::from(seats)) == Some(field.count),
                        "field {} count must equal perSeat times the room capacity",
                        field.name
                    );
                }
            }
        }
        Ok(())
    }

    pub fn compile(&mut self, protocol: u8, hz: u8) -> Result<()> {
        if let Some(r) = &mut self.input {
            r.compile(512).context("input layout")?;
        }
        if let Some(r) = &mut self.view {
            r.compile(8192).context("view layout")?;
        }
        if let Some(finish) = &mut self.finish {
            ensure!(protocol == 2, "finishWhen requires protocol 2");
            finish
                .compile(
                    self.view
                        .as_ref()
                        .context("finishWhen needs a view layout")?,
                )
                .context("finishWhen")?;
        }
        if let Some(policy) = &mut self.idle {
            policy.compile(
                self.view
                    .as_ref()
                    .context("idleSnapshots needs a view layout")?,
                protocol,
                hz,
            )?;
        }
        Ok(())
    }
    // Called after validating all private views, including unoccupied seats.
    pub fn finished(&self, views: &[Vec<u8>]) -> Result<bool> {
        let Some(condition) = &self.finish else {
            return Ok(false);
        };
        let end = condition.matches(&views[0]);
        ensure!(
            views.iter().skip(1).all(|v| condition.matches(v) == end),
            "finishWhen must agree across all private views"
        );
        Ok(end)
    }
    pub fn input(&self, bytes: &[u8]) -> Result<()> {
        if let Some(record) = &self.input {
            record.check(bytes)?;
        }
        Ok(())
    }
}

// Parse each row separately so a duplicate key cannot silently replace a value.
struct Payload(Value);
impl<'de> Deserialize<'de> for Payload {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        struct Object;
        impl<'a> serde::de::Visitor<'a> for Object {
            type Value = Payload;
            fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                f.write_str("a payload object")
            }
            fn visit_map<M: serde::de::MapAccess<'a>>(
                self,
                mut map: M,
            ) -> Result<Payload, M::Error> {
                let mut values = serde_json::Map::new();
                while let Some(name) = map.next_key::<String>()? {
                    if values.contains_key(&name) {
                        return Err(serde::de::Error::custom("duplicate payload field"));
                    }
                    let value = if name == "rows" {
                        Value::Array(
                            map.next_value::<Vec<Payload>>()?
                                .into_iter()
                                .map(|p| p.0)
                                .collect(),
                        )
                    } else {
                        map.next_value()?
                    };
                    values.insert(name, value);
                }
                Ok(Payload(Value::Object(values)))
            }
        }
        d.deserialize_map(Object)
    }
}

pub fn codec(
    root: &Path,
    kind: &str,
    pack: Option<String>,
    unpack: Option<String>,
) -> Result<Value> {
    let p = crate::project::manifest(root)?;
    let contract_id = p.contract().hex();
    let input = kind == "input";
    let record = if input { p.layout.input } else { p.layout.view };
    let Some(mut data) = pack.as_ref().or(unpack.as_ref()).cloned() else {
        return Ok(
            json!({"ok":true,"kind":kind,"contractId":contract_id,"requireContract":p.require_contract,"endian":"little","opaque":record.is_none(),"layout":record,"idleSnapshots":p.layout.idle,"finishWhen":p.layout.finish}),
        );
    };
    let record = record.context("project leaves this payload opaque")?;
    if data == "-" {
        data.clear();
        io::stdin()
            .take(1024 * 1024 + 1)
            .read_to_string(&mut data)?;
    }
    ensure!(data.len() <= 1024 * 1024, "codec input exceeds 1 MiB");
    let bytes = if pack.is_some() {
        record.pack(&serde_json::from_str::<Payload>(&data)?.0)?
    } else {
        let hex = data.trim();
        ensure!(
            hex.len() <= 16384
                && hex.len().is_multiple_of(2)
                && hex.bytes().all(|b| b.is_ascii_hexdigit()),
            "expected hexadecimal byte pairs"
        );
        (0..hex.len())
            .step_by(2)
            .map(|i| u8::from_str_radix(&hex[i..i + 2], 16))
            .collect::<Result<Vec<_>, _>>()?
    };
    let decoded = record.unpack(&bytes)?;
    let hex: String = bytes.iter().map(|b| format!("{b:02x}")).collect();
    Ok(
        json!({"ok":true,"kind":kind,"contractId":contract_id,"bytes":bytes,"hex":hex,"value":decoded}),
    )
}

#[cfg(test)]
mod cadence_tests {
    use super::*;
    fn example() -> Value {
        json!({"view":{"fields":[{"name":"state","type":"i16","min":-7,"max":23},
            {"name":"id","type":"u32"},{"name":"scores","type":"i8","count":2}],
            "repeat":[{"name":"row","type":"u8"}],"maxRows":3},
            "idleSnapshots":{"everyTicks":8,"whenAny":[{"field":"state","equals":-7},{"field":"id","notEquals":0}]}})
    }
    #[test]
    fn compiled_conditions_handle_signed_values_staggering_and_priority() {
        let mut layout: Layout = serde_json::from_value(example()).unwrap();
        layout.compile(2, 8).unwrap();
        let policy = layout.idle.unwrap();
        let idle = [249, 255, 0, 0, 0, 0, 0, 0];
        let active = [0; 8];
        assert_eq!(policy.delivery(4, 3, false, &idle, &idle), Delivery::Skip);
        assert_eq!(
            policy.delivery(3, 3, false, &idle, &idle),
            Delivery::Protected
        );
        assert_eq!(
            policy.delivery(4, 3, true, &idle, &idle),
            Delivery::Protected
        );
        assert_eq!(
            policy.delivery(4, 3, false, &active, &idle),
            Delivery::Protected
        );
        assert_eq!(
            policy.delivery(4, 3, false, &idle, &active),
            Delivery::Protected
        );
        assert_eq!(
            policy.delivery(4, 3, false, &active, &active),
            Delivery::Normal
        );
        let mut ended = idle;
        ended[5] = 128;
        assert_eq!(
            policy.delivery(4, 3, false, &idle, &ended),
            Delivery::Protected
        );
        assert_eq!(policy.delivery(4, 3, false, &ended, &ended), Delivery::Skip);
    }
    #[test]
    fn completion_requires_consensus_even_for_different_private_results() {
        let mut data = example();
        data.as_object_mut().unwrap().remove("idleSnapshots");
        data["finishWhen"] = json!({"field":"state","notEquals":0});
        let mut layout: Layout = serde_json::from_value(data.clone()).unwrap();
        assert!(layout.compile(1, 0).is_err());
        layout.compile(2, 1).unwrap();
        let a = vec![249, 255, 0, 0, 0, 0, 0, 0];
        let b = vec![2, 0, 0, 0, 0, 0, 0, 0];
        let empty = vec![0; 8];
        assert!(!layout.finished(&[empty.clone(), empty.clone()]).unwrap());
        assert!(layout.finished(&[a.clone(), b]).unwrap());
        assert!(layout.finished(&[a, empty]).is_err());
        data.as_object_mut().unwrap().remove("view");
        assert!(
            serde_json::from_value::<Layout>(data)
                .unwrap()
                .compile(2, 30)
                .is_err()
        );
    }
    #[test]
    fn bad_conditions_are_rejected_before_worker_start() {
        let valid = |data, version, hz| {
            serde_json::from_value::<Layout>(data)
                .ok()
                .is_some_and(|mut l| l.compile(version, hz).is_ok())
        };
        assert!(!valid(example(), 1, 8));
        assert!(!valid(example(), 2, 7));
        for item in [
            json!(null),
            json!({}),
            json!({"field":"missing","equals":0}),
            json!({"field":"row","equals":0}),
            json!({"field":"state","equals":-8}),
            json!({"field":"scores","equals":0}),
            json!({"field":"state","notEquals":1,"equals":0}),
            json!({"field":"state","equals":null}),
            json!({"field":"id","equals":0}),
        ] {
            let mut data = example();
            data["idleSnapshots"]["whenAny"][0] = item;
            assert!(!valid(data, 2, 8));
        }
        let mut data = example();
        data["idleSnapshots"]["everyTicks"] = json!(1);
        assert!(!valid(data, 2, 8));
        let layout = Layout::default();
        assert_eq!(
            serde_json::to_value(layout).unwrap(),
            json!({"input":null,"view":null})
        );
    }
}
