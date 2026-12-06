// Shared physical layout contract. Search belongs to summarier, not its consumers.
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};

type Result<T> = std::result::Result<T, String>;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Field {
    pub name: String,
    pub offset: u64,
    pub size: u64,
    pub type_name: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Region {
    pub offset: u64,
    pub bytes: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Placement {
    pub region: usize,
    pub offset: u64,
    pub stride: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Layout {
    pub base: u64,
    pub bytes: u64,
    pub regions: Vec<Region>,
    pub fields: BTreeMap<String, Placement>,
    pub split_fields: BTreeSet<String>,
}

pub fn add(left: u64, right: u64) -> Result<u64> {
    left.checked_add(right)
        .ok_or("layout address overflow".into())
}

pub fn align_up(value: u64, alignment: u64) -> Result<u64> {
    if alignment == 0 {
        return Err("zero alignment".into());
    }
    let rest = value % alignment;
    add(value, if rest == 0 { 0 } else { alignment - rest })
}

fn common_alignment(left: u64, right: u64) -> Result<u64> {
    if left == 0 || right == 0 {
        return Err("zero alignment".into());
    }
    let (mut a, mut b) = (left, right);
    while b != 0 {
        (a, b) = (b, a % b);
    }
    (left / a)
        .checked_mul(right)
        .ok_or("alignment overflow".into())
}

pub fn validate_fields(fields: &[Field], stride: u64) -> Result<()> {
    if fields.is_empty() || stride == 0 {
        return Err("missing complete fields or stride".into());
    }
    let mut sorted: Vec<_> = fields.iter().collect();
    sorted.sort_by_key(|field| (field.offset, &field.name));
    let mut names = BTreeSet::new();
    let mut end = 0;
    for field in sorted {
        if field.name.is_empty()
            || !names.insert(&field.name)
            || field.size == 0
            || field.offset < end
        {
            return Err("duplicate, empty, or overlapping field".into());
        }
        end = add(field.offset, field.size)?;
        if end > stride {
            return Err(format!("field {} exceeds element stride", field.name));
        }
    }
    Ok(())
}

// Empty split set means AoS. A nonempty set yields one stream per selected
// member followed by residual AoS with its original slots and stride retained.
pub fn construct(
    base: u64,
    instances: u64,
    stride: u64,
    fields: &[Field],
    split: &BTreeSet<String>,
    line: u64,
) -> Result<Layout> {
    validate_fields(fields, stride)?;
    if instances == 0 || line == 0 {
        return Err("zero instances or cache line".into());
    }
    let names: BTreeSet<_> = fields.iter().map(|f| f.name.clone()).collect();
    if !split.is_subset(&names) {
        return Err("split set contains unknown members".into());
    }
    let mut layout = Layout {
        base,
        bytes: 0,
        regions: Vec::new(),
        fields: BTreeMap::new(),
        split_fields: split.clone(),
    };
    let mut sorted: Vec<_> = fields.iter().filter(|f| split.contains(&f.name)).collect();
    sorted.sort_by_key(|field| (field.offset, &field.name));
    let mut cursor = base;
    for field in sorted {
        let typ = field
            .type_name
            .as_deref()
            .ok_or_else(|| format!("missing type for {}", field.name))?;
        let (size, alignment) = crate::type_layout::type_layout(typ)
            .ok_or_else(|| format!("unsupported LP64 member type: {} ({typ})", field.name))?;
        if size != field.size
            || add(base, field.offset)? % alignment != 0
            || stride % alignment != 0
            || size % alignment != 0
        {
            return Err(format!(
                "member {} violates LP64 size/alignment",
                field.name
            ));
        }
        if layout.regions.is_empty() {
            if cursor % alignment != 0 {
                return Err("fixed base violates first stream alignment".into());
            }
        } else {
            cursor = align_up(cursor, common_alignment(line, alignment)?)?;
        }
        let bytes = instances.checked_mul(size).ok_or("stream size overflow")?;
        let region = layout.regions.len();
        layout.regions.push(Region {
            offset: cursor - base,
            bytes,
        });
        layout.fields.insert(
            field.name.clone(),
            Placement {
                region,
                offset: 0,
                stride: size,
            },
        );
        cursor = add(cursor, bytes)?;
    }
    if split.len() != fields.len() {
        if !layout.regions.is_empty() {
            // Every original member address keeps its modulo-line position in residual AoS.
            let distance = cursor
                .checked_sub(base)
                .ok_or("residual offset underflow")?;
            let mut alignment = line;
            for field in fields.iter().filter(|f| !split.contains(&f.name)) {
                let natural = field
                    .type_name
                    .as_deref()
                    .and_then(crate::type_layout::type_layout)
                    .map(|(_, a)| a)
                    .unwrap_or(stride);
                alignment = common_alignment(alignment, natural)?;
            }
            cursor = add(base, align_up(distance, alignment)?)?;
        }
        let bytes = instances
            .checked_mul(stride)
            .ok_or("residual size overflow")?;
        let region = layout.regions.len();
        layout.regions.push(Region {
            offset: cursor - base,
            bytes,
        });
        for field in fields.iter().filter(|f| !split.contains(&f.name)) {
            layout.fields.insert(
                field.name.clone(),
                Placement {
                    region,
                    offset: field.offset,
                    stride,
                },
            );
        }
        cursor = add(cursor, bytes)?;
    }
    layout.bytes = cursor - base;
    layout.validate(instances, fields)?;
    Ok(layout)
}

impl Layout {
    pub fn organization(&self) -> &'static str {
        if self.split_fields.is_empty() {
            "aos"
        } else if self.split_fields.len() == self.fields.len() {
            "soa"
        } else {
            "partial_soa"
        }
    }

    pub fn validate(&self, instances: u64, fields: &[Field]) -> Result<()> {
        if instances == 0
            || self.bytes == 0
            || self.regions.is_empty()
            || fields.len() != self.fields.len()
        {
            return Err("incomplete physical layout".into());
        }
        add(self.base, self.bytes)?;
        let mut regions: Vec<_> = self.regions.iter().enumerate().collect();
        regions.sort_by_key(|(_, r)| r.offset);
        let mut end = 0;
        for (_, region) in regions {
            if region.bytes == 0 || region.offset < end {
                return Err("empty/overlapping region".into());
            }
            end = add(region.offset, region.bytes)?;
            if end > self.bytes {
                return Err("region exceeds allocation".into());
            }
        }
        if end != self.bytes {
            return Err("allocation size differs from region end".into());
        }
        let names: BTreeSet<_> = fields.iter().map(|f| f.name.clone()).collect();
        if names.len() != fields.len() || !self.split_fields.is_subset(&names) {
            return Err("invalid complete field or split set".into());
        }
        let mut occupied: BTreeMap<usize, Vec<(u64, u64, u64)>> = BTreeMap::new();
        for field in fields {
            let p = self
                .fields
                .get(&field.name)
                .ok_or("missing member placement")?;
            let region = self.regions.get(p.region).ok_or("invalid member region")?;
            let end = add(p.offset, field.size)?;
            if field.size == 0 || p.stride == 0 || end > p.stride {
                return Err("member exceeds instance stride".into());
            }
            let last = (instances - 1)
                .checked_mul(p.stride)
                .ok_or("member extent overflow")?;
            if add(last, end)? > region.bytes {
                return Err("member exceeds region".into());
            }
            if self.split_fields.contains(&field.name) && (p.offset != 0 || p.stride != field.size)
            {
                return Err("split member is not a contiguous stream".into());
            }
            occupied
                .entry(p.region)
                .or_default()
                .push((p.offset, end, p.stride));
        }
        if occupied.len() != self.regions.len() {
            return Err("unused storage region".into());
        }
        for members in occupied.values_mut() {
            members.sort_unstable();
            let mut previous = None;
            for &(start, end, stride) in members.iter() {
                if previous.is_some_and(|(last_end, last_stride)| {
                    start < last_end || stride != last_stride
                }) {
                    return Err("overlapping members or mixed strides in one region".into());
                }
                previous = Some((end, stride));
            }
        }
        for name in &self.split_fields {
            let region = self.fields[name].region;
            if occupied[&region].len() != 1 {
                return Err("split stream shares its region".into());
            }
        }
        let residual: BTreeSet<_> = self
            .fields
            .iter()
            .filter(|(name, _)| !self.split_fields.contains(*name))
            .map(|(_, p)| p.region)
            .collect();
        if residual.len() > 1 {
            return Err("residual AoS spans multiple regions".into());
        }
        Ok(())
    }

    pub fn address(&self, field: &str, linear: u64, delta: u64) -> Result<u64> {
        let p = self
            .fields
            .get(field)
            .ok_or("unknown member in address mapping")?;
        let region = self.regions.get(p.region).ok_or("missing storage region")?;
        let step = linear
            .checked_mul(p.stride)
            .ok_or("address stride overflow")?;
        add(
            add(add(add(self.base, region.offset)?, step)?, p.offset)?,
            delta,
        )
    }

    pub fn to_json(&self) -> Value {
        json!({
            "base": self.base, "bytes": self.bytes, "organization": self.organization(),
            "split_fields": self.split_fields,
            "regions": self.regions.iter().map(|r| json!({"offset":r.offset,"bytes":r.bytes})).collect::<Vec<_>>(),
            "fields": self.fields.iter().map(|(name,p)| json!({"name":name,"region":p.region,"offset":p.offset,"stride":p.stride})).collect::<Vec<_>>()
        })
    }

    pub fn from_json(value: &Value) -> Result<Self> {
        let mut split_fields = BTreeSet::new();
        for name in array(value, "split_fields")? {
            let name = name.as_str().ok_or("invalid split member")?.to_string();
            if !split_fields.insert(name) {
                return Err("duplicate split member".into());
            }
        }
        let regions = array(value, "regions")?
            .iter()
            .map(|r| {
                Ok(Region {
                    offset: number(r, "offset")?,
                    bytes: number(r, "bytes")?,
                })
            })
            .collect::<Result<Vec<_>>>()?;
        let mut fields = BTreeMap::new();
        for p in array(value, "fields")? {
            let name = p
                .get("name")
                .and_then(Value::as_str)
                .ok_or("missing placement name")?
                .to_string();
            let region =
                usize::try_from(number(p, "region")?).map_err(|_| "region index overflow")?;
            if fields
                .insert(
                    name,
                    Placement {
                        region,
                        offset: number(p, "offset")?,
                        stride: number(p, "stride")?,
                    },
                )
                .is_some()
            {
                return Err("duplicate placement".into());
            }
        }
        let layout = Self {
            base: number(value, "base")?,
            bytes: number(value, "bytes")?,
            regions,
            fields,
            split_fields,
        };
        if value.get("organization").and_then(Value::as_str) != Some(layout.organization()) {
            return Err("inconsistent layout organization".into());
        }
        Ok(layout)
    }
}

pub fn number(value: &Value, key: &str) -> Result<u64> {
    value
        .get(key)
        .and_then(Value::as_u64)
        .ok_or_else(|| format!("missing integer {key}"))
}

pub fn array<'a>(value: &'a Value, key: &str) -> Result<&'a Vec<Value>> {
    value
        .get(key)
        .and_then(Value::as_array)
        .ok_or_else(|| format!("missing array {key}"))
}

pub fn fields_json(fields: &[Field]) -> Value {
    Value::Array(
        fields
            .iter()
            .map(|f| json!({"name":f.name,"offset":f.offset,"size":f.size,"type":f.type_name}))
            .collect(),
    )
}

pub fn fields_from_json(value: &Value) -> Result<Vec<Field>> {
    value
        .as_array()
        .ok_or("missing source fields")?
        .iter()
        .map(|f| {
            Ok(Field {
                name: f
                    .get("name")
                    .and_then(Value::as_str)
                    .ok_or("missing field name")?
                    .into(),
                offset: number(f, "offset")?,
                size: number(f, "size")?,
                type_name: f.get("type").and_then(Value::as_str).map(str::to_string),
            })
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    fn fields() -> Vec<Field> {
        vec![
            Field {
                name: "a".into(),
                offset: 0,
                size: 8,
                type_name: Some("long".into()),
            },
            Field {
                name: "b".into(),
                offset: 8,
                size: 16,
                type_name: Some("long[2]".into()),
            },
            Field {
                name: "cold".into(),
                offset: 24,
                size: 8,
                type_name: Some("long".into()),
            },
        ]
    }
    #[test]
    fn multiple_streams_keep_cold_residual_slots_and_roundtrip() {
        let fields = fields();
        let split = BTreeSet::from(["a".into(), "b".into()]);
        let layout = construct(32, 6, 32, &fields, &split, 64).unwrap();
        assert_eq!(layout.organization(), "partial_soa");
        assert_eq!(layout.fields["a"].stride, 8);
        assert_eq!(layout.fields["b"].stride, 16);
        assert_eq!(layout.fields["cold"].offset, 24);
        assert_eq!(layout.fields["cold"].stride, 32);
        assert_eq!(layout.address("b", 2, 8).unwrap(), 168);
        assert_eq!(layout.regions[2].offset % 64, 0);
        assert_eq!(Layout::from_json(&layout.to_json()).unwrap(), layout);
    }
    #[test]
    fn full_soa_allocates_cold_fields_and_rejects_overflow() {
        let fields = fields();
        let split = fields.iter().map(|f| f.name.clone()).collect();
        let layout = construct(32, 6, 32, &fields, &split, 64).unwrap();
        assert_eq!(layout.organization(), "soa");
        assert_eq!(layout.regions.len(), 3);
        assert_eq!(layout.fields["cold"].stride, 8);
        assert!(construct(32, u64::MAX, 32, &fields, &split, 64).is_err());
        let mut broken = layout.clone();
        broken.regions[1].offset = 0;
        assert!(broken.validate(6, &fields).is_err());
    }
}
