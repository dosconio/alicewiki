use regex::Regex;
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::env;
use std::fs;
use std::path::{Path, PathBuf};

#[path = "../../array_layout.rs"]
mod array_layout;
#[path = "../../type_layout.rs"]
mod type_layout;
use array_layout::Layout as PhysicalLayout;

type Result<T> = std::result::Result<T, String>;
type Attributes = BTreeMap<String, String>;

#[derive(Debug)]
struct Graph {
    nodes: BTreeMap<String, Attributes>,
    edges: Vec<(String, String, Attributes)>,
}

struct GraphParser {
    declaration: Regex,
    declaration_start: Regex,
    attribute: Regex,
}

impl GraphParser {
    fn new() -> Self {
        Self {
            // Quoted labels can contain brackets and escaped quotes; edges span lines.
            declaration: Regex::new(
                r#"(?m)^\s*"((?:\\.|[^"\\])*)"\s*(?:--\s*"((?:\\.|[^"\\])*)"\s*)?\[((?:"(?:\\.|[^"\\])*"|[^"\]])*)\]\s*;"#,
            ).unwrap(),
            declaration_start: Regex::new(r#"(?m)^\s*""#).unwrap(),
            attribute: Regex::new(
                r#"\s*([A-Za-z_][A-Za-z_0-9]*)\s*=\s*(?:"((?:\\.|[^"\\])*)"|([^,\s]+))\s*(?:,|$)"#,
            ).unwrap(),
        }
    }

    fn attributes(&self, text: &str) -> Result<Attributes> {
        let mut attributes = BTreeMap::new();
        let mut remaining = text;
        while !remaining.trim().is_empty() {
            let captures = self
                .attribute
                .captures(remaining)
                .ok_or_else(|| format!("无法解析 DOT 属性：{}", remaining.trim()))?;
            let full = captures.get(0).unwrap();
            if full.start() != 0 {
                return Err(format!("DOT 属性前有无法识别的内容：{}", remaining.trim()));
            }
            let key = captures[1].to_string();
            let value = match captures.get(2) {
                Some(value) => unescape(value.as_str())?,
                None => captures[3].to_string(),
            };
            if attributes.insert(key.clone(), value).is_some() {
                return Err(format!("重复 DOT 属性：{key}"));
            }
            remaining = &remaining[full.end()..];
        }
        Ok(attributes)
    }

    fn parse(&self, text: &str) -> Result<Graph> {
        if !text.trim_start().starts_with("graph ") || !text.trim_end().ends_with('}') {
            return Err("不是现有 generator 输出的完整无向 DOT 图".into());
        }
        let mut graph = Graph {
            nodes: BTreeMap::new(),
            edges: Vec::new(),
        };
        let mut parsed = 0;
        for captures in self.declaration.captures_iter(text) {
            parsed += 1;
            let left = unescape(&captures[1])?;
            let attributes = self.attributes(&captures[3])?;
            if let Some(right) = captures.get(2) {
                graph
                    .edges
                    .push((left, unescape(right.as_str())?, attributes));
            } else if graph.nodes.insert(left.clone(), attributes).is_some() {
                return Err(format!("重复节点：{left}"));
            }
        }
        if parsed != self.declaration_start.find_iter(text).count() {
            return Err("存在无法解析的节点或边声明，拒绝忽略部分输入".into());
        }
        if graph.nodes.is_empty() {
            return Err("图中没有节点".into());
        }
        for (left, right, _) in &graph.edges {
            if !graph.nodes.contains_key(left) || !graph.nodes.contains_key(right) {
                return Err(format!("边引用了不存在的节点：{left} -- {right}"));
            }
        }
        Ok(graph)
    }

    fn read(&self, path: &Path) -> Result<Graph> {
        self.parse(&read_text(path)?)
            .map_err(|error| format!("{}：{error}", path.display()))
    }
}

fn unescape(text: &str) -> Result<String> {
    let mut output = String::with_capacity(text.len());
    let mut chars = text.chars();
    while let Some(ch) = chars.next() {
        if ch != '\\' {
            output.push(ch);
            continue;
        }
        output.push(match chars.next() {
            Some('"') => '"',
            Some('\\') => '\\',
            Some('n') => '\n',
            Some('r') => '\r',
            Some('t') => '\t',
            other => return Err(format!("不支持的 DOT 字符转义：{other:?}")),
        });
    }
    Ok(output)
}

fn read_text(path: &Path) -> Result<String> {
    fs::read_to_string(path).map_err(|error| format!("读取 {} 失败：{error}", path.display()))
}

fn required<'a>(attributes: &'a Attributes, key: &str) -> Result<&'a str> {
    attributes
        .get(key)
        .map(String::as_str)
        .ok_or_else(|| format!("缺少属性 {key}"))
}

fn number(attributes: &Attributes, key: &str) -> Result<u64> {
    required(attributes, key)?
        .parse()
        .map_err(|_| format!("属性 {key} 不是有效的非负整数"))
}

fn positive(attributes: &Attributes, key: &str) -> Result<u64> {
    let value = number(attributes, key)?;
    if value == 0 {
        Err(format!("属性 {key} 必须大于零"))
    } else {
        Ok(value)
    }
}

fn extent(offset: u64, size: u64) -> Result<u64> {
    offset
        .checked_add(size)
        .ok_or_else(|| "地址或范围溢出".into())
}

fn dimensions(text: &str) -> Result<Vec<u64>> {
    let values: Vec<u64> = text
        .split(',')
        .map(|value| {
            value
                .parse::<u64>()
                .map_err(|_| format!("无效数组维度：{text}"))
        })
        .collect::<Result<_>>()?;
    if values.is_empty() || values.contains(&0) {
        return Err(format!("数组维度必须非空且大于零：{text}"));
    }
    Ok(values)
}

// The suffix may contain member-array indices; consume only declared outer dimensions.
fn array_access<'a>(label: &'a str, array: &str, bounds: &[u64]) -> Result<(Vec<u64>, &'a str)> {
    let mut suffix = label
        .strip_prefix(array)
        .ok_or_else(|| format!("节点不属于数组 {array}：{label}"))?;
    let mut indices = Vec::with_capacity(bounds.len());
    for bound in bounds {
        let rest = suffix
            .strip_prefix('[')
            .ok_or_else(|| format!("数组下标缺失：{label}"))?;
        let end = rest
            .find(']')
            .ok_or_else(|| format!("数组下标未闭合：{label}"))?;
        let index: u64 = rest[..end]
            .parse()
            .map_err(|_| format!("无效数组下标：{label}"))?;
        if index >= *bound {
            return Err(format!("数组下标越界：{label}"));
        }
        indices.push(index);
        suffix = &rest[end + 1..];
    }
    if !suffix.starts_with('.') {
        return Err(format!("缺少结构体成员路径：{label}"));
    }
    Ok((indices, suffix))
}

fn check_member_path(suffix: &str, field: &str) -> Result<()> {
    let remainder = suffix
        .strip_prefix(field)
        .ok_or_else(|| format!("访问路径 {suffix} 与成员标识 {field} 不匹配"))?;
    if !matches!(remainder.chars().next(), None | Some('.' | '[' | '+')) {
        return Err(format!("访问路径 {suffix} 与成员标识 {field} 的边界不匹配"));
    }
    Ok(())
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct FieldLayout {
    offset: u64,
    size: u64,
}

#[derive(Debug)]
struct Structure {
    name: String,
    fields: BTreeMap<String, FieldLayout>,
    field_types: BTreeMap<String, String>,
    array_base: Option<u64>,
    element_size: Option<u64>,
}

fn uniform_optional(graph: &Graph, key: &str) -> Result<Option<u64>> {
    let mut result = None;
    for attributes in graph.nodes.values() {
        if attributes.contains_key(key) {
            let value = number(attributes, key)?;
            if result.is_some_and(|previous| previous != value) {
                return Err(format!("字段图中的 {key} 不一致"));
            }
            result = Some(value);
        }
    }
    Ok(result)
}

fn structure(graph: &Graph, name: String) -> Result<Structure> {
    let mut fields = BTreeMap::new();
    let mut field_types = BTreeMap::new();
    let prefix = format!("{name}::");
    for (label, attributes) in &graph.nodes {
        let field = label
            .strip_prefix(&prefix)
            .ok_or_else(|| format!("结构体字段身份不一致：{label}"))?;
        if required(attributes, "field")? != format!(".{field}") {
            return Err(format!("成员标识不一致：{label}"));
        }
        let layout = FieldLayout {
            offset: number(attributes, "offset")?,
            size: positive(attributes, "size")?,
        };
        if number(attributes, "field_offset")? != layout.offset
            || number(attributes, "field_size")? != layout.size
        {
            return Err(format!("成员范围描述不一致：{label}"));
        }
        extent(layout.offset, layout.size)?;
        fields.insert(field.to_string(), layout);
        if let Some(type_name) = attributes.get("type") {
            field_types.insert(field.to_string(), type_name.clone());
        }
    }
    validate_nonoverlap(&fields)?;
    Ok(Structure {
        name,
        fields,
        field_types,
        array_base: uniform_optional(graph, "array_base")?,
        element_size: uniform_optional(graph, "array_elem_size")?,
    })
}

fn validate_nonoverlap(fields: &BTreeMap<String, FieldLayout>) -> Result<()> {
    let mut ranges: Vec<_> = fields.iter().collect();
    ranges.sort_by_key(|(name, layout)| (layout.offset, *name));
    let mut previous_end = 0;
    for (name, layout) in ranges {
        if layout.size == 0 || layout.offset < previous_end {
            return Err(format!(
                "字段 {name} 范围为空或与其他字段重叠，当前阶段不支持该布局"
            ));
        }
        previous_end = extent(layout.offset, layout.size)?;
    }
    Ok(())
}

#[derive(Debug)]
struct ProposedLayout {
    stride: u64,
    line: u64,
    fields: BTreeMap<String, FieldLayout>,
}

fn parse_layout(
    text: &str,
    target: &str,
    original: &BTreeMap<String, FieldLayout>,
) -> Result<ProposedLayout> {
    let mut fields = BTreeMap::new();
    let mut pending = None;
    let mut name = None;
    let mut stride = None;
    let mut line_size = None;
    for line in text.lines().map(str::trim) {
        if let Some(value) = line.strip_prefix("Target: ") {
            if name.replace(value).is_some() {
                return Err("重复 Target".into());
            }
        } else if let Some(value) = line.strip_prefix("Cacheline size: ") {
            if line_size
                .replace(value.parse::<u64>().map_err(|_| "无效缓存行大小")?)
                .is_some()
            {
                return Err("重复缓存行大小".into());
            }
        } else if let Some(value) = line.strip_prefix("- ") {
            if pending.replace(value.to_string()).is_some() {
                return Err("成员缺少 placement".into());
            }
        } else if let Some(value) = line.strip_prefix("placement: ") {
            let field = pending.take().ok_or("placement 没有关联成员")?;
            let mut parts = value.split_whitespace();
            let offset = parts
                .next()
                .and_then(|part| part.strip_prefix("offset="))
                .ok_or("缺少 placement offset")?
                .parse::<u64>()
                .map_err(|_| "无效 placement offset")?;
            let size = parts
                .next()
                .and_then(|part| part.strip_prefix("size="))
                .ok_or("缺少 placement size")?
                .parse::<u64>()
                .map_err(|_| "无效 placement size")?;
            if parts.next().is_some()
                || fields.insert(field, FieldLayout { offset, size }).is_some()
            {
                return Err("重复或无法识别的 placement".into());
            }
        } else if let Some(value) = line.strip_prefix("Layout size with line isolation: ") {
            if stride
                .replace(value.parse::<u64>().map_err(|_| "无效建议布局大小")?)
                .is_some()
            {
                return Err("重复建议布局大小".into());
            }
        } else if !line.is_empty()
            && !line.starts_with("Alignment: ")
            && !line.starts_with("Remedy: ")
            && !line.starts_with('=')
            && !line.starts_with("[Cacheline ")
            && !line.starts_with("used=")
        {
            return Err(format!("无法识别的布局报告内容：{line}"));
        }
    }
    if pending.is_some() || name != Some(target) {
        return Err("成员 placement 缺失或 Target 不匹配".into());
    }
    let stride = stride
        .filter(|size| *size > 0)
        .ok_or("缺少有效的建议布局大小")?;
    let line = line_size
        .filter(|size| *size > 0)
        .ok_or("缺少有效的缓存行大小")?;
    if fields.len() != original.len() {
        return Err("建议布局遗漏冷字段或增加了未知字段".into());
    }
    for (field, layout) in &fields {
        if original.get(field).map(|item| item.size) != Some(layout.size) {
            return Err(format!("建议字段 {field} 不存在或大小改变"));
        }
        if extent(layout.offset, layout.size)? > stride {
            return Err(format!("建议字段 {field} 越界"));
        }
    }
    validate_nonoverlap(&fields)?;
    Ok(ProposedLayout {
        stride,
        line,
        fields,
    })
}

#[derive(Debug)]
struct AccessNode {
    field: usize,
    indices: Vec<u64>,
    member_delta: u64,
    access_size: u64,
    original_address: u64,
}

#[derive(Debug)]
struct AccessEdge {
    left: usize,
    right: usize,
    counts: [u64; 4],
}

#[derive(Debug)]
struct FieldMetadata {
    name: String,
    type_name: Option<String>,
}

#[derive(Debug)]
struct ArrayInput {
    name: String,
    bounds: Vec<u64>,
    instances: u64,
    base: u64,
    stride: u64,
    structure: String,
    original_fields: Vec<FieldLayout>,
    field_metadata: Vec<FieldMetadata>,
    proposed: ProposedLayout,
    nodes: Vec<AccessNode>,
    edges: Vec<AccessEdge>,
    selected: ArrayDecision,
    recorded_score: f64,
}

fn json_number(value: &Value, key: &str) -> Result<u64> {
    value
        .get(key)
        .and_then(Value::as_u64)
        .ok_or_else(|| format!("JSON 缺少有效整数 {key}"))
}

#[derive(Debug)]
struct ArrayDecision {
    order: Vec<usize>,
    layout: PhysicalLayout,
    source_fields: Vec<array_layout::Field>,
    score: f64,
    action: String,
    parameters: Parameters,
    source_structure: String,
}

fn decision(
    path: &Path,
    name: &str,
    bounds: &[u64],
    base: u64,
    stride: u64,
    edge_count: usize,
) -> Result<(ArrayDecision, f64, u64)> {
    let value: Value = serde_json::from_str(&read_text(path)?).map_err(|e| e.to_string())?;
    decision_value(&value, name, bounds, base, stride, edge_count)
}

fn decision_value(
    value: &Value,
    name: &str,
    bounds: &[u64],
    base: u64,
    stride: u64,
    edge_count: usize,
) -> Result<(ArrayDecision, f64, u64)> {
    if json_number(&value, "schema_version")? != 3 {
        return Err(
            "需要 summarier schema_version=3 的完整布局判决；请重建 summarier 并重跑 make opt"
                .into(),
        );
    }
    let source = value
        .get("source")
        .and_then(Value::as_str)
        .ok_or("decision 缺少 source")?;
    if Path::new(source).file_name().and_then(|p| p.to_str())
        != Some(format!("graph.{name}.dot").as_str())
    {
        return Err("decision source 与数组图不匹配".into());
    }
    let json_bounds: Vec<_> = array_layout::array(&value, "bounds")?
        .iter()
        .map(|v| v.as_u64().ok_or("无效 bounds".into()))
        .collect::<Result<_>>()?;
    if json_bounds != bounds {
        return Err("decision 数组维度不一致".into());
    }
    let alignment = value.get("alignment").ok_or("缺少 alignment")?;
    let parameters = value.get("parameters").ok_or("缺少评分参数")?;
    let float = |object: &Value, key: &str| {
        object
            .get(key)
            .and_then(Value::as_f64)
            .filter(|v| v.is_finite())
            .ok_or_else(|| format!("缺少有效数值 {key}"))
    };
    let parameters = Parameters {
        k: float(parameters, "k")?,
        g: float(parameters, "g")?,
        gamma: float(parameters, "gamma")?,
        line: json_number(parameters, "line")?,
    };
    parameters.validate()?;
    let line = parameters.line;
    if json_number(alignment, "array_base")? != base
        || json_number(alignment, "element_stride")? != stride
        || json_number(alignment, "line_size")? != line
        || json_number(alignment, "base_mod_line")? != base % line
    {
        return Err("decision 基址、步长或缓存行不一致".into());
    }
    let order: Vec<_> = array_layout::array(&value, "axis_order")?
        .iter()
        .map(|v| {
            v.as_u64()
                .and_then(|v| usize::try_from(v).ok())
                .ok_or("无效轴编号".into())
        })
        .collect::<Result<_>>()?;
    if order.len() != bounds.len()
        || order
            .iter()
            .copied()
            .collect::<BTreeSet<_>>()
            .iter()
            .copied()
            .ne(0..bounds.len())
    {
        return Err("decision 轴序不是完整排列".into());
    }
    let fields = array_layout::fields_from_json(value.get("source_fields").ok_or("缺少完整字段")?)?;
    array_layout::validate_fields(&fields, stride)?;
    let instances = bounds
        .iter()
        .try_fold(1u64, |a, b| a.checked_mul(*b))
        .ok_or("元素数溢出")?;
    let layout = PhysicalLayout::from_json(value.get("physical_layout").ok_or("缺少选中布局")?)?;
    layout.validate(instances, &fields)?;
    let selected_fields: BTreeSet<_> = array_layout::array(&value, "selected_fields")?
        .iter()
        .map(|v| {
            v.as_str()
                .and_then(|s| s.strip_prefix('.'))
                .map(str::to_string)
                .ok_or("无效选中成员".into())
        })
        .collect::<Result<_>>()?;
    if selected_fields != layout.split_fields
        || selected_fields.len() != array_layout::array(&value, "selected_fields")?.len()
    {
        return Err("选中成员集合与物理布局不一致".into());
    }
    let action = value
        .get("action")
        .and_then(Value::as_str)
        .ok_or("缺少 action")?
        .to_string();
    let selected_stride = json_number(&value, "element_stride")?;
    let expected_stride = if action == "instance_padding" {
        array_layout::align_up(stride, line)?
    } else {
        stride
    };
    let expected_base = if action == "instance_padding" {
        array_layout::align_up(base, line)?
    } else {
        base
    };
    let expected = array_layout::construct(
        expected_base,
        instances,
        expected_stride,
        &fields,
        &layout.split_fields,
        line,
    )?;
    if expected != layout
        || (layout.organization() == "soa" && selected_stride != 0)
        || (layout.organization() != "soa" && selected_stride != expected_stride)
    {
        return Err("选中物理布局不符合记录的策略或统一布局约定".into());
    }
    let valid_action = match action.as_str() {
        "keep" => layout.organization() == "aos" && order.iter().copied().eq(0..bounds.len()),
        "axis_permutation" => {
            layout.organization() == "aos" && order.iter().copied().ne(0..bounds.len())
        }
        "instance_padding" => layout.organization() == "aos",
        "partial_soa" => layout.organization() == "partial_soa",
        "full_soa" => layout.organization() == "soa",
        _ => false,
    };
    if !valid_action {
        return Err("选中动作与存储组织不一致".into());
    }
    let selected_score = float(&value, "selected_score")?;
    let recorded_score = float(&value, "current_score")?;
    let candidates = array_layout::array(&value, "candidates")?;
    let baseline_candidates: Vec<_> = candidates
        .iter()
        .filter(|c| c.get("action").and_then(Value::as_str) == Some("keep"))
        .collect();
    if baseline_candidates.len() != 1 {
        return Err("缺少唯一基线候选".into());
    }
    compare_baseline(recorded_score, float(baseline_candidates[0], "score")?)?;
    if !candidates.iter().any(|c| {
        c.get("action").and_then(Value::as_str) == Some(action.as_str())
            && c.get("axis_order") == value.get("axis_order")
            && c.get("physical_layout") == value.get("physical_layout")
            && c.get("score").and_then(Value::as_f64) == Some(selected_score)
            && c.get("edges").and_then(Value::as_u64) == Some(edge_count as u64)
    }) {
        return Err("选中布局没有对应的完整候选记录".into());
    }
    let source_structure = value
        .get("structure")
        .and_then(Value::as_str)
        .ok_or("缺少结构体身份")?
        .into();
    Ok((
        ArrayDecision {
            order,
            layout,
            source_fields: fields,
            score: selected_score,
            action,
            parameters,
            source_structure,
        },
        recorded_score,
        line,
    ))
}

fn load_array(
    directory: &Path,
    name: &str,
    graph: &Graph,
    structures: &[std::result::Result<Structure, String>],
) -> Result<ArrayInput> {
    let first = graph.nodes.values().next().ok_or("数组图为空")?;
    let bounds = dimensions(required(first, "dims")?)?;
    let base = number(first, "base_address")?;
    let stride = positive(first, "elem_size")?;
    let instances = bounds
        .iter()
        .try_fold(1_u64, |product, bound| product.checked_mul(*bound))
        .ok_or("数组元素总数溢出")?;
    let bytes = instances.checked_mul(stride).ok_or("数组总大小溢出")?;
    extent(base, bytes)?;
    let mut accessed = BTreeMap::new();
    let mut access_shapes = HashMap::new();
    for (label, attributes) in &graph.nodes {
        if required(attributes, "label")? != label {
            return Err(format!("节点 {label} 的 label 属性与节点身份不一致"));
        }
        if dimensions(required(attributes, "dims")?)? != bounds
            || number(attributes, "base_address")? != base
            || positive(attributes, "elem_size")? != stride
        {
            return Err(format!("节点 {label} 的维度、基址或元素步长不一致"));
        }
        let (_, suffix) = array_access(label, name, &bounds)?;
        let field_path = required(attributes, "field")?;
        check_member_path(suffix, field_path)?;
        let field = field_path
            .strip_prefix('.')
            .filter(|name| !name.is_empty())
            .ok_or_else(|| format!("节点 {label} 没有有效成员标识"))?;
        let layout = FieldLayout {
            offset: number(attributes, "field_offset")?,
            size: positive(attributes, "field_size")?,
        };
        if extent(layout.offset, layout.size)? > stride {
            return Err(format!("节点 {label} 的成员越过原元素范围"));
        }
        if let Some(previous) = accessed.insert(field.to_string(), layout.clone()) {
            if previous != layout {
                return Err(format!("成员 {field} 的原始范围不一致"));
            }
        }
        let shape = (
            field_path,
            number(attributes, "offset")?,
            positive(attributes, "size")?,
        );
        if let Some(previous) = access_shapes.insert(suffix, shape) {
            if previous != shape {
                return Err(format!(
                    "访问路径 {suffix} 在不同数组元素中的成员、偏移或访问大小不一致"
                ));
            }
        }
    }
    let matches: Vec<_> = structures
        .iter()
        .filter_map(|item| item.as_ref().ok())
        .filter(|structure| {
            structure.array_base.is_none_or(|value| value == base)
                && structure.element_size.is_none_or(|value| value == stride)
                && accessed
                    .iter()
                    .all(|(field, layout)| structure.fields.get(field) == Some(layout))
                && structure
                    .fields
                    .values()
                    .all(|layout| extent(layout.offset, layout.size).is_ok_and(|end| end <= stride))
        })
        .collect();
    if matches.len() != 1 {
        return Err(format!(
            "无法唯一关联结构体字段图：匹配 {} 个（字段名、偏移、大小及可用的数组元数据均需一致）",
            matches.len()
        ));
    }
    let structure = matches[0];
    let layout_path = directory.join(format!("graph.{}.layout.txt", structure.name));
    let proposed = parse_layout(
        &read_text(&layout_path)?,
        &structure.name,
        &structure.fields,
    )
    .map_err(|error| format!("{}：{error}", layout_path.display()))?;
    instances
        .checked_mul(proposed.stride)
        .and_then(|bytes| base.checked_add(bytes))
        .ok_or("建议布局的数组地址范围溢出")?;
    let field_ids: HashMap<_, _> = structure
        .fields
        .keys()
        .enumerate()
        .map(|(index, name)| (name.as_str(), index))
        .collect();
    let mut node_ids = HashMap::new();
    let mut nodes = Vec::with_capacity(graph.nodes.len());
    for (label, attributes) in &graph.nodes {
        let (indices, _) = array_access(label, name, &bounds)?;
        let linear = indices
            .iter()
            .zip(&bounds)
            .try_fold(0_u64, |index, (value, bound)| {
                index.checked_mul(*bound)?.checked_add(*value)
            })
            .ok_or("数组线性下标溢出")?;
        let field = required(attributes, "field")?
            .strip_prefix('.')
            .ok_or("无效字段标识")?;
        let offset = number(attributes, "offset")?;
        let size = positive(attributes, "size")?;
        let member_delta = offset
            .checked_sub(structure.fields[field].offset)
            .ok_or("访问偏移位于成员起点之前")?;
        if extent(member_delta, size)? > structure.fields[field].size {
            return Err(format!("访问 {label} 越过成员范围"));
        }
        let address = linear
            .checked_mul(stride)
            .and_then(|value| value.checked_add(base))
            .and_then(|value| value.checked_add(offset))
            .ok_or("原访问地址溢出")?;
        extent(address, size)?;
        node_ids.insert(label.as_str(), nodes.len());
        nodes.push(AccessNode {
            field: field_ids[field],
            indices,
            member_delta,
            access_size: size,
            original_address: address,
        });
    }
    let mut edges = Vec::with_capacity(graph.edges.len());
    let mut identities = BTreeSet::new();
    for (left, right, attributes) in &graph.edges {
        let left = node_ids[left.as_str()];
        let right = node_ids[right.as_str()];
        if !identities.insert((left.min(right), left.max(right))) {
            return Err("数组图包含重复无向边".into());
        }
        let counts = [
            number(attributes, "count1")?,
            number(attributes, "count2")?,
            number(attributes, "count3")?,
            number(attributes, "count4")?,
        ];
        let alpha = counts[0].checked_add(counts[1]).ok_or("alpha 计数溢出")?;
        let beta = counts[2].checked_add(counts[3]).ok_or("beta 计数溢出")?;
        if number(attributes, "alpha")? != alpha || number(attributes, "beta")? != beta {
            return Err("边的 alpha/beta 与 count1..count4 不一致".into());
        }
        edges.push(AccessEdge {
            left,
            right,
            counts,
        });
    }
    if edges.is_empty() {
        return Err("数组图没有可评价的边".into());
    }
    let (selected, recorded_score, line) = decision(
        &directory.join(format!("graph.{name}.decision.json")),
        name,
        &bounds,
        base,
        stride,
        edges.len(),
    )?;
    if line != proposed.line {
        return Err("数组判决与字段布局使用了不同缓存行大小".into());
    }
    let source_fields: Vec<_> = structure
        .fields
        .iter()
        .map(|(name, field)| array_layout::Field {
            name: name.clone(),
            offset: field.offset,
            size: field.size,
            type_name: structure.field_types.get(name).cloned(),
        })
        .collect();
    if selected.source_structure != structure.name || selected.source_fields != source_fields {
        return Err("summarier 完整字段与当前字段图不一致；请重跑 make opt".into());
    }
    Ok(ArrayInput {
        name: name.to_string(),
        bounds,
        instances,
        base,
        stride,
        structure: structure.name.clone(),
        original_fields: structure.fields.values().cloned().collect(),
        field_metadata: structure
            .fields
            .keys()
            .map(|name| FieldMetadata {
                name: name.clone(),
                type_name: structure.field_types.get(name).cloned(),
            })
            .collect(),
        proposed,
        nodes,
        edges,
        selected,
        recorded_score,
    })
}

#[derive(Debug, Clone, Copy)]
struct Parameters {
    k: f64,
    g: f64,
    gamma: f64,
    line: u64,
}

impl Default for Parameters {
    fn default() -> Self {
        Self {
            k: 1.0,
            g: 15.0,
            gamma: 10.0,
            line: 64,
        }
    }
}

impl Parameters {
    fn validate(&self) -> Result<()> {
        if !self.k.is_finite()
            || self.k < 0.0
            || !self.g.is_finite()
            || self.g < 0.0
            || !self.gamma.is_finite()
            || self.gamma <= 0.0
            || self.line == 0
        {
            return Err(
                "评分参数无效：k/g 必须为有限非负数，gamma 为有限正数，line 为正整数".into(),
            );
        }
        Ok(())
    }
}

#[derive(Debug, Default, Clone)]
struct Score {
    total: f64,
    af: f64,
    competition: f64,
    same_line_alpha: u128,
    same_line_edges: usize,
    edge_count: usize,
}

// Candidate-independent scoring: only the address vector changes with a layout.
fn evaluate(
    nodes: &[AccessNode],
    edges: &[AccessEdge],
    addresses: &[u64],
    parameters: &Parameters,
) -> Result<Score> {
    parameters.validate()?;
    if nodes.is_empty() || addresses.len() != nodes.len() {
        return Err("评分地址数量与访问节点数量不一致，或节点为空".into());
    }
    if edges.is_empty() {
        return Err("没有可评分的边".into());
    }

    // Compute inclusive cache-line ranges once per node, outside the edge loop.
    let mut lines = Vec::with_capacity(nodes.len());
    for (index, (node, address)) in nodes.iter().zip(addresses).enumerate() {
        let size_minus_one = node
            .access_size
            .checked_sub(1)
            .ok_or_else(|| format!("评分节点 {index} 的访问大小为零"))?;
        let end = address
            .checked_add(size_minus_one)
            .ok_or_else(|| format!("评分节点 {index} 的访问地址范围溢出"))?;
        lines.push((address / parameters.line, end / parameters.line));
    }

    let mut score = Score::default();
    for (index, edge) in edges.iter().enumerate() {
        let left = lines
            .get(edge.left)
            .ok_or_else(|| format!("评分边 {index} 的左端节点不存在"))?;
        let right = lines
            .get(edge.right)
            .ok_or_else(|| format!("评分边 {index} 的右端节点不存在"))?;
        let same_line = left.0 <= right.1 && right.0 <= left.1;
        let alpha = edge.counts[0]
            .checked_add(edge.counts[1])
            .ok_or("评分边 alpha 计数溢出")?;
        let beta = edge.counts[2]
            .checked_add(edge.counts[3])
            .ok_or("评分边 beta 计数溢出")?;
        let (af, competition) = if same_line {
            score.same_line_alpha = score
                .same_line_alpha
                .checked_add(u128::from(alpha))
                .ok_or("同行竞争计数总和溢出")?;
            score.same_line_edges += 1;
            (parameters.k * beta as f64, parameters.g * alpha as f64)
        } else {
            (
                parameters.k * (alpha as f64 + beta as f64) / parameters.gamma,
                0.0,
            )
        };
        if !af.is_finite() || !competition.is_finite() {
            return Err(format!("评分边 {index} 的加权分数溢出"));
        }
        // Match summarier's edge order and arithmetic; do not clamp negative scores.
        score.total += af - competition;
        score.af += af;
        score.competition += competition;
        score.edge_count += 1;
    }
    if !score.total.is_finite() || !score.af.is_finite() || !score.competition.is_finite() {
        return Err("评分总和溢出".into());
    }
    Ok(score)
}

fn compare_baseline(recorded: f64, computed: f64) -> Result<(f64, f64)> {
    if !recorded.is_finite() || !computed.is_finite() {
        return Err("基线分数必须为有限数值".into());
    }
    let difference = computed - recorded;
    let tolerance = 1e-6 * recorded.abs().max(1.0);
    if !difference.is_finite() || difference.abs() > tolerance {
        return Err(format!(
            "基线不一致：复算={computed:.12}，current_score={recorded:.12}，差值={difference:+.12}，容差={tolerance:.12}；请核对 k/g/gamma、输入产物和地址映射"
        ));
    }
    Ok((difference, tolerance))
}

struct Baseline {
    score: Score,
    difference: f64,
    tolerance: f64,
}

fn baseline(input: &ArrayInput, parameters: &Parameters) -> Result<Baseline> {
    if input.selected.parameters.k != parameters.k
        || input.selected.parameters.g != parameters.g
        || input.selected.parameters.gamma != parameters.gamma
        || input.selected.parameters.line != parameters.line
    {
        return Err("命令行评分参数与 summarier 判决不一致；请用相同参数重跑 make opt".into());
    }
    if input.proposed.line != parameters.line {
        return Err("命令行 line 与输入产物不一致".into());
    }
    let addresses: Vec<_> = input
        .nodes
        .iter()
        .map(|node| node.original_address)
        .collect();
    let original_order: Vec<_> = (0..input.bounds.len()).collect();
    let mapped = map_layout(input, &original_order, input.stride, &input.original_fields)?;
    if mapped != addresses {
        return Err("统一布局映射未能还原原访问地址".into());
    }
    let score = evaluate(&input.nodes, &input.edges, &addresses, parameters)?;
    let (difference, tolerance) = compare_baseline(input.recorded_score, score.total)?;
    Ok(Baseline {
        score,
        difference,
        tolerance,
    })
}

fn source_fields(input: &ArrayInput, fields: &[FieldLayout]) -> Vec<array_layout::Field> {
    fields
        .iter()
        .zip(&input.field_metadata)
        .map(|(f, m)| array_layout::Field {
            name: m.name.clone(),
            offset: f.offset,
            size: f.size,
            type_name: m.type_name.clone(),
        })
        .collect()
}

fn aos_layout(input: &ArrayInput, stride: u64, fields: &[FieldLayout]) -> Result<PhysicalLayout> {
    if fields.len() != input.original_fields.len()
        || fields
            .iter()
            .zip(&input.original_fields)
            .any(|(f, o)| f.size != o.size)
    {
        return Err("AoS 成员数量或大小改变".into());
    }
    array_layout::construct(
        input.base,
        input.instances,
        stride,
        &source_fields(input, fields),
        &BTreeSet::new(),
        input.proposed.line,
    )
}

// AoS is an adapter to the same physical mapping used by SoA.
fn map_layout(
    input: &ArrayInput,
    order: &[usize],
    stride: u64,
    fields: &[FieldLayout],
) -> Result<Vec<u64>> {
    map_physical_layout(input, order, &aos_layout(input, stride, fields)?)
}

fn map_physical_layout(
    input: &ArrayInput,
    order: &[usize],
    layout: &PhysicalLayout,
) -> Result<Vec<u64>> {
    if order.len() != input.bounds.len()
        || order
            .iter()
            .copied()
            .collect::<BTreeSet<_>>()
            .iter()
            .copied()
            .ne(0..input.bounds.len())
    {
        return Err("布局轴序不是完整排列".into());
    }
    layout.validate(
        input.instances,
        &source_fields(input, &input.original_fields),
    )?;
    input
        .nodes
        .iter()
        .map(|node| {
            if node.indices.len() != input.bounds.len() {
                return Err("访问维数不一致".into());
            }
            let mut linear = 0u64;
            for &axis in order {
                if node.indices[axis] >= input.bounds[axis] {
                    return Err("访问下标越界".into());
                }
                linear = linear
                    .checked_mul(input.bounds[axis])
                    .and_then(|v| v.checked_add(node.indices[axis]))
                    .ok_or("线性下标溢出")?;
            }
            if linear >= input.instances {
                return Err("线性下标越过元素数".into());
            }
            let field = input.original_fields.get(node.field).ok_or("无效成员 ID")?;
            if extent(node.member_delta, node.access_size)? > field.size {
                return Err("访问越过成员范围".into());
            }
            let address = layout.address(
                &input.field_metadata[node.field].name,
                linear,
                node.member_delta,
            )?;
            extent(address, node.access_size)?;
            Ok(address)
        })
        .collect()
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum CandidateKind {
    Original,
    Fields,
    Axes,
    Combined,
}

impl CandidateKind {
    const ALL: [Self; 4] = [Self::Original, Self::Fields, Self::Axes, Self::Combined];

    fn name(self) -> &'static str {
        match self {
            Self::Original => "原布局",
            Self::Fields => "仅字段重排",
            Self::Axes => "数组转置/转SoA",
            Self::Combined => "组合变换",
        }
    }
    fn changes(self) -> u8 {
        match self {
            Self::Original => 0,
            Self::Combined => 2,
            _ => 1,
        }
    }
}

#[derive(Debug)]
struct Candidate {
    kind: CandidateKind,
    order: Vec<usize>,
    layout: PhysicalLayout,
    score: Score,
}

enum CandidateRow {
    Ready(Candidate),
    Failed(String),
}

// First find the maximum, then break near-ties against that fixed maximum.
fn choose_candidate(candidates: &[&Candidate], tolerance: f64) -> Option<usize> {
    let maximum = candidates
        .iter()
        .map(|candidate| candidate.score.total)
        .max_by(f64::total_cmp)?;
    candidates
        .iter()
        .enumerate()
        .filter(|(_, candidate)| maximum - candidate.score.total <= tolerance)
        .min_by(|(_, left), (_, right)| {
            (left.kind.changes(), left.layout.bytes, &left.order).cmp(&(
                right.kind.changes(),
                right.layout.bytes,
                &right.order,
            ))
        })
        .map(|(index, _)| index)
}

fn score_layout(
    input: &ArrayInput,
    parameters: &Parameters,
    kind: CandidateKind,
    order: &[usize],
    layout: PhysicalLayout,
) -> Result<Candidate> {
    let addresses = map_physical_layout(input, order, &layout)?;
    let score = evaluate(&input.nodes, &input.edges, &addresses, parameters)?;
    Ok(Candidate {
        kind,
        order: order.to_vec(),
        layout,
        score,
    })
}

// Apply the already selected logical strategy. Never search axes or split sets.
fn combined_layout(input: &ArrayInput) -> Result<PhysicalLayout> {
    let selected = &input.selected;
    let fields: Vec<_> = input.proposed.fields.values().cloned().collect();
    let mut stride = input.proposed.stride;
    if selected.action == "instance_padding" {
        stride = array_layout::align_up(stride, input.proposed.line)?;
    }
    array_layout::construct(
        selected.layout.base,
        input.instances,
        stride,
        &source_fields(input, &fields),
        &selected.layout.split_fields,
        input.proposed.line,
    )
}

fn comparison(
    input: &ArrayInput,
    parameters: &Parameters,
    baseline: &Baseline,
) -> Vec<CandidateRow> {
    let original_order: Vec<_> = (0..input.bounds.len()).collect();
    let fields: Vec<_> = input.proposed.fields.values().cloned().collect();
    let to_row = |result: Result<Candidate>| match result {
        Ok(candidate) => CandidateRow::Ready(candidate),
        Err(error) => CandidateRow::Failed(error),
    };
    let original = Ok(Candidate {
        kind: CandidateKind::Original,
        order: original_order.clone(),
        layout: aos_layout(input, input.stride, &input.original_fields)
            .expect("Validated baseline"),
        score: baseline.score.clone(),
    });
    let reordered = aos_layout(input, input.proposed.stride, &fields)
        .and_then(|l| score_layout(input, parameters, CandidateKind::Fields, &original_order, l));
    let selected = score_layout(
        input,
        parameters,
        CandidateKind::Axes,
        &input.selected.order,
        input.selected.layout.clone(),
    )
    .and_then(|candidate| {
        compare_baseline(input.selected.score, candidate.score.total)
            .map_err(|e| format!("summarier 最佳布局复算不一致：{e}"))?;
        Ok(candidate)
    });
    let combined = combined_layout(input).and_then(|l| {
        score_layout(
            input,
            parameters,
            CandidateKind::Combined,
            &input.selected.order,
            l,
        )
    });
    vec![
        to_row(original),
        to_row(reordered),
        to_row(selected),
        to_row(combined),
    ]
}

fn recommendation(rows: &[CandidateRow], baseline: &Baseline) -> usize {
    let eligible: Vec<_> = rows
        .iter()
        .enumerate()
        .filter_map(|(index, row)| match row {
            CandidateRow::Ready(candidate)
                if candidate.score.total > baseline.score.total + baseline.tolerance =>
            {
                Some((index, candidate))
            }
            _ => None,
        })
        .collect();
    let candidates: Vec<_> = eligible.iter().map(|(_, candidate)| *candidate).collect();
    choose_candidate(&candidates, baseline.tolerance).map_or(0, |selected| eligible[selected].0)
}

fn count_change(current: u128, original: u128) -> String {
    if current >= original {
        format!("+{}", current - original)
    } else {
        format!("-{}", original - current)
    }
}

fn comparison_summary(
    input: &ArrayInput,
    rows: &[CandidateRow],
    baseline: &Baseline,
    detail: bool,
) -> bool {
    let selected = recommendation(rows, baseline);
    println!("\n| 候选 | 总分变化 | AF 变化 | 同行竞争变化 | 空间倍率 | 结论 |");
    println!("|---|---:|---:|---:|---:|---|");
    let kinds = CandidateKind::ALL;
    let original_bytes = input.instances * input.stride;
    let mut complete = true;
    for (index, (kind, row)) in kinds.iter().zip(rows).enumerate() {
        match row {
            CandidateRow::Ready(candidate) => {
                let conclusion = if index == selected {
                    if index == 0 {
                        "推荐保持（基线）"
                    } else {
                        "推荐"
                    }
                } else if index == 0 {
                    "基线"
                } else {
                    "—"
                };
                println!(
                    "| {} | {:+.6} | {:+.6} | {} | {:.3} | {} |",
                    kind.name(),
                    candidate.score.total - baseline.score.total,
                    candidate.score.af - baseline.score.af,
                    count_change(
                        candidate.score.same_line_alpha,
                        baseline.score.same_line_alpha
                    ),
                    candidate.layout.bytes as f64 / original_bytes as f64,
                    conclusion
                );
            }
            CandidateRow::Failed(_) => {
                println!("| {} | — | — | — | — | 无法评价 |", kind.name());
                complete = false;
            }
        }
    }
    for (kind, row) in kinds.iter().zip(rows) {
        match row {
            CandidateRow::Ready(candidate) => {
                if !detail {
                    continue;
                }
                let layout = &candidate.layout;
                let stride = if !layout.split_fields.is_empty() {
                    "各成员独立步长".to_string()
                } else {
                    format!("元素步长={}", layout.fields.values().next().unwrap().stride)
                };
                println!(
                    "  {}：存储组织={}；轴序={:?}；{}；实际基址={}；数组占用={} 字节（原布局的 {:.3} 倍）",
                    kind.name(),
                    if !layout.split_fields.is_empty() {
                        if layout.organization() == "soa" {
                            "完整 SoA"
                        } else {
                            "partial-SoA"
                        }
                    } else {
                        "AoS"
                    },
                    candidate.order,
                    stride,
                    layout.base,
                    layout.bytes,
                    layout.bytes as f64 / original_bytes as f64
                );
            }
            CandidateRow::Failed(error) => println!("  {}不可评价：{}", kind.name(), error),
        }
    }
    if !detail {
        if let Some(CandidateRow::Ready(candidate)) = rows.get(selected) {
            println!(
                "  推荐布局：{}；存储组织={}；轴序={:?}；总占用={} 字节",
                candidate.kind.name(),
                match candidate.layout.organization() {
                    "soa" => "完整 SoA",
                    "partial_soa" => "partial-SoA",
                    _ => "AoS",
                },
                candidate.order,
                candidate.layout.bytes
            );
        }
        if !complete {
            println!("  部分候选评价失败，推荐仅覆盖成功评价的候选。");
        }
        return complete;
    }
    for (kind, row) in kinds.iter().zip(rows) {
        let CandidateRow::Ready(candidate) = row else {
            continue;
        };
        let layout = &candidate.layout;
        if layout.split_fields.is_empty() {
            continue;
        }
        println!(
            "  {}所选布局分区（含冷成员；残余 AoS 保留步长和空洞）：",
            kind.name()
        );
        for (index, region) in layout.regions.iter().enumerate() {
            println!(
                "    区 {}：相对偏移={}；起址={}；大小={} 字节",
                index,
                region.offset,
                layout.base + region.offset,
                region.bytes
            );
            for (name, p) in layout.fields.iter().filter(|(_, p)| p.region == index) {
                println!(
                    "      {}：区内偏移={}；实例步长={}；{}",
                    name,
                    p.offset,
                    p.stride,
                    if layout.split_fields.contains(name) {
                        "独立字段流"
                    } else {
                        "残余 AoS"
                    }
                );
            }
        }
    }
    println!("  数组策略直接采用 summarier 选中的成员集合、轴序和完整分区，并校验分数复现。");
    println!("  组合变换将该决策应用于建议字段布局并复算；不搜索组合最优。");
    println!("  推荐仅针对已评价的数组内部模型分数；同行竞争变化为负表示减少，空间代价单独列出。");
    if !complete {
        println!("  部分候选评价失败，当前推荐仅供已成功评价的候选间比较。");
    }
    complete
}

struct Options {
    directory: PathBuf,
    parameters: Parameters,
    detail: bool,
}

fn options() -> Result<Option<Options>> {
    let mut options = Options {
        directory: PathBuf::from("."),
        parameters: Parameters::default(),
        detail: false,
    };
    let mut arguments = env::args().skip(1);
    let mut directory_seen = false;
    while let Some(argument) = arguments.next() {
        match argument.as_str() {
            "-h" | "--help" => {
                println!(
                    "Usage: conflict_resolver [directory] [--k N] [--g N] [--gamma N] [--line N] [--detail]\n校验输入并复现基线，再比较四类策略；--detail 显示输入校验、各候选布局和分区明细。"
                );
                return Ok(None);
            }
            "--detail" => options.detail = true,
            "--k" | "--g" | "--gamma" | "--line" => {
                let value = arguments
                    .next()
                    .ok_or_else(|| format!("{argument} 缺少参数"))?;
                if argument == "--line" {
                    options.parameters.line = value.parse().map_err(|_| "--line 必须为正整数")?;
                } else {
                    let value: f64 = value
                        .parse()
                        .map_err(|_| format!("{argument} 必须为有限数值"))?;
                    match argument.as_str() {
                        "--k" => options.parameters.k = value,
                        "--g" => options.parameters.g = value,
                        _ => options.parameters.gamma = value,
                    }
                }
            }
            _ if argument.starts_with('-') => return Err(format!("未知参数：{argument}")),
            _ => {
                if directory_seen {
                    return Err("只能指定一个输入目录".into());
                }
                options.directory = PathBuf::from(argument);
                directory_seen = true;
            }
        }
    }
    options.parameters.validate()?;
    Ok(Some(options))
}

fn summary(input: &ArrayInput) {
    println!("\n数组：{} → {}", input.name, input.structure);
    println!(
        "  维度：{:?}；元素数：{}；基址：{}（mod {} = {}）",
        input.bounds,
        input.instances,
        input.base,
        input.proposed.line,
        input.base % input.proposed.line
    );
    println!(
        "  元素大小：{} → {} 字节；完整字段数：{}；建议 placement：{}",
        input.stride,
        input.proposed.stride,
        input.original_fields.len(),
        input.proposed.fields.len()
    );
    println!(
        "  输入校验通过：{} 个访问节点，{} 条边；summarier 已选轴序：{:?}",
        input.nodes.len(),
        input.edges.len(),
        input.selected.order
    );
    let member_accesses = input
        .nodes
        .iter()
        .filter(|node| node.member_delta != 0)
        .count();
    let accessed: BTreeSet<_> = input.nodes.iter().map(|node| node.field).collect();
    let min_address = input
        .nodes
        .iter()
        .map(|node| node.original_address)
        .min()
        .unwrap();
    let max_end = input
        .nodes
        .iter()
        .map(|node| node.original_address + node.access_size)
        .max()
        .unwrap();
    let dimensionality = input.nodes[0].indices.len();
    let self_edges = input
        .edges
        .iter()
        .filter(|edge| edge.left == edge.right)
        .count();
    let weighted_edges = input
        .edges
        .iter()
        .filter(|edge| edge.counts.iter().any(|count| *count != 0))
        .count();
    println!(
        "  已访问成员：{}；成员内部访问：{}；下标维数：{}；原访问范围：[{}, {})",
        accessed.len(),
        member_accesses,
        dimensionality,
        min_address,
        max_end
    );
    println!(
        "  非零计数边：{}；自环边：{}；已有 current_score：{}",
        weighted_edges, self_edges, input.recorded_score
    );
}

fn baseline_summary(baseline: &Baseline) {
    let score = &baseline.score;
    println!(
        "  基线复现通过：总分={:.12}；差值={:+.12}；容差={:.12}",
        score.total, baseline.difference, baseline.tolerance
    );
    println!(
        "  AF 收益部分={:.12}；竞争惩罚={:.12}；总分=AF−竞争惩罚（浮点舍入内一致）",
        score.af, score.competition
    );
    println!(
        "  同行跨 worker 写关系计数={}；共享缓存行边={}/{}（按完整访问范围判定）",
        score.same_line_alpha, score.same_line_edges, score.edge_count
    );
}

fn run(options: Options) -> Result<()> {
    let mut paths: Vec<PathBuf> = fs::read_dir(&options.directory)
        .map_err(|error| format!("无法读取目录 {}：{error}", options.directory.display()))?
        .map(|entry| {
            entry
                .map(|entry| entry.path())
                .map_err(|error| error.to_string())
        })
        .collect::<Result<_>>()?;
    paths.sort();
    let parser = GraphParser::new();
    let mut structures = Vec::new();
    for path in &paths {
        let Some(name) = path
            .file_name()
            .and_then(|name| name.to_str())
            .and_then(|name| name.strip_prefix("graph."))
            .and_then(|name| name.strip_suffix(".fields.dot"))
        else {
            continue;
        };
        if name.is_empty() {
            continue;
        }
        let parsed = parser
            .read(path)
            .and_then(|graph| structure(&graph, name.to_string()));
        if let Err(error) = &parsed {
            eprintln!("字段图不可用 {}：{error}", path.display());
        }
        structures.push(parsed);
    }
    println!(
        "conflict_resolver：基线复现与组合布局比较（k={}，g={}，gamma={}，line={}）",
        options.parameters.k,
        options.parameters.g,
        options.parameters.gamma,
        options.parameters.line
    );
    let mut input_ready = 0;
    let mut ready = 0;
    let mut compared = 0;
    let mut failed = 0;
    let mut skipped = 0;
    for path in &paths {
        let Some(name) = path
            .file_name()
            .and_then(|name| name.to_str())
            .and_then(|name| name.strip_prefix("graph."))
            .and_then(|name| name.strip_suffix(".decision.json"))
        else {
            continue;
        };
        let result = parser
            .read(&options.directory.join(format!("graph.{name}.dot")))
            .and_then(|graph| {
                // Scalar arrays are intentionally outside this stage's scope.
                if !graph
                    .nodes
                    .values()
                    .any(|attributes| attributes.contains_key("field"))
                {
                    return Ok(None);
                }
                let input = load_array(&options.directory, name, &graph, &structures)?;
                if input.proposed.line != options.parameters.line {
                    return Err("命令行 line 与输入产物不一致".into());
                }
                Ok(Some(input))
            });
        match result {
            Ok(Some(input)) => {
                if options.detail {
                    summary(&input);
                } else {
                    println!("\n数组：{} → {}", input.name, input.structure);
                }
                input_ready += 1;
                match baseline(&input, &options.parameters) {
                    Ok(baseline) => {
                        if options.detail {
                            baseline_summary(&baseline);
                        } else {
                            println!("  基线复现通过；原布局总分={:.6}", baseline.score.total);
                        }
                        ready += 1;
                        let rows = comparison(&input, &options.parameters, &baseline);
                        if comparison_summary(&input, &rows, &baseline, options.detail) {
                            compared += 1;
                        } else {
                            failed += 1;
                        }
                    }
                    Err(error) => {
                        eprintln!("\n数组 {name} 基线复现失败：{error}");
                        failed += 1;
                    }
                }
            }
            Ok(None) => {
                skipped += 1;
            }
            Err(error) => {
                eprintln!("\n数组 {name} 不可评价：{error}");
                failed += 1;
            }
        }
    }
    println!(
        "\n输入校验通过：{input_ready}；基线复现通过：{ready}；候选比较完成：{compared}；失败：{failed}；跳过基本类型数组：{skipped}"
    );
    if options.detail {
        println!("已核对 summarier 评分参数、完整字段及布局；产物仍需来自一致采样。");
    }
    // A bad array is reported independently; other arrays still produce their summaries.
    if failed > 0 {
        return Err("部分数组输入校验、基线复现或候选评价失败".into());
    }
    if ready == 0 {
        return Err("没有找到可复现基线的结构体数组 decision 产物".into());
    }
    Ok(())
}

fn main() {
    match options().and_then(|options| options.map(run).unwrap_or(Ok(()))) {
        Ok(()) => {}
        Err(error) => {
            eprintln!("conflict_resolver：{error}");
            std::process::exit(1);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dot_handles_member_indices_and_multiline_edges() {
        let graph = GraphParser::new()
            .parse(
                r#"graph G {
            "a[0].member[2]" [label="a[0].member[2]", size=8];
            "a[0].member[2]" -- "a[0].member[2]" [
                alpha=1, beta=2
            ];
        }"#,
            )
            .unwrap();
        assert_eq!(graph.nodes.len(), 1);
        assert_eq!(graph.edges.len(), 1);
        let (indices, suffix) = array_access("a[0].member[2]", "a", &[1]).unwrap();
        assert_eq!(indices, [0]);
        assert_eq!(suffix, ".member[2]");
        assert!(array_access("a[1].member[2]", "a", &[1]).is_err());
        assert!(check_member_path(suffix, ".member").is_ok());
        assert!(check_member_path(".member_other", ".member").is_err());
    }

    #[test]
    fn dot_rejects_partial_parse_and_missing_endpoints() {
        let parser = GraphParser::new();
        assert!(
            parser
                .parse("graph G {\n\"a\" [size=1];\n\"broken\" [size=];\n}")
                .is_err()
        );
        assert!(
            parser
                .parse("graph G {\n\"a\" [size=1];\n\"a\" -- \"b\" [alpha=1];\n}")
                .is_err()
        );
    }

    #[test]
    fn proposed_layout_must_keep_cold_fields_and_fit_stride() {
        let original = BTreeMap::from([
            ("hot".into(), FieldLayout { offset: 0, size: 8 }),
            ("cold".into(), FieldLayout { offset: 8, size: 8 }),
        ]);
        let header = "Target: S\nCacheline size: 64\n";
        let hot = "  - hot\n    placement: offset=0 size=8\n";
        let cold = "  - cold\n    placement: offset=64 size=8\n";
        assert!(
            parse_layout(
                &format!("{header}{hot}Layout size with line isolation: 128"),
                "S",
                &original
            )
            .is_err()
        );
        assert!(
            parse_layout(
                &format!("{header}{hot}{cold}Layout size with line isolation: 64"),
                "S",
                &original
            )
            .is_err()
        );
        let layout = parse_layout(
            &format!("{header}{hot}{cold}Layout size with line isolation: 128"),
            "S",
            &original,
        )
        .unwrap();
        assert_eq!(layout.stride, 128);
        assert_eq!(layout.fields["cold"].offset, 64);
    }

    fn access(address: u64, size: u64) -> AccessNode {
        AccessNode {
            field: 0,
            indices: vec![0],
            member_delta: 0,
            access_size: size,
            original_address: address,
        }
    }

    #[test]
    fn scoring_covers_spanning_accesses_cross_line_pairs_and_self_edges() {
        let nodes = [access(60, 8), access(64, 8), access(128, 8)];
        let edges = [
            AccessEdge {
                left: 0,
                right: 1,
                counts: [2, 3, 4, 6],
            },
            AccessEdge {
                left: 1,
                right: 2,
                counts: [0, 2, 3, 1],
            },
            AccessEdge {
                left: 2,
                right: 2,
                counts: [0, 1, 0, 2],
            },
        ];
        let score = evaluate(&nodes, &edges, &[60, 64, 128], &Parameters::default()).unwrap();
        // 60..67 shares line 1 with 64..71; count2 also contributes to mapped alpha.
        assert!((score.total + 77.4).abs() < 1e-10);
        assert!((score.af - 12.6).abs() < 1e-10);
        assert_eq!(score.competition, 90.0);
        assert_eq!(score.same_line_alpha, 6);
        assert_eq!(score.same_line_edges, 2);
        assert_eq!(score.edge_count, 3);
        assert!(compare_baseline(-77.4, score.total).is_ok());

        // Scoring consumes the supplied layout, not the node's original address.
        let moved = evaluate(&nodes, &edges, &[60, 128, 256], &Parameters::default()).unwrap();
        assert!((moved.total + 10.9).abs() < 1e-10);
        assert!((moved.af - 4.1).abs() < 1e-10);
        assert_eq!(moved.competition, 15.0);
        assert_eq!(moved.same_line_alpha, 1);
    }

    #[test]
    fn baseline_comparison_rejects_mismatch_but_accepts_roundoff_and_negative_scores() {
        assert!(compare_baseline(22413.5, 22413.500000009528).is_ok());
        assert!(compare_baseline(-100.0, -100.00005).is_ok());
        assert!(compare_baseline(0.0, 0.0000005).is_ok());
        assert!(compare_baseline(0.0, 0.000002).is_err());
        assert!(compare_baseline(22413.5, 22000.0).is_err());
        assert!(compare_baseline(0.0, f64::NAN).is_err());
        assert!(compare_baseline(f64::INFINITY, 0.0).is_err());
    }

    #[test]
    fn scoring_rejects_invalid_addresses_endpoints_and_parameters() {
        let nodes = [access(0, 8)];
        let edges = [AccessEdge {
            left: 0,
            right: 0,
            counts: [0, 1, 0, 0],
        }];
        let parameters = Parameters::default();
        assert!(evaluate(&nodes, &edges, &[], &parameters).is_err());
        assert!(evaluate(&nodes, &edges, &[u64::MAX], &parameters).is_err());
        assert!(evaluate(&[access(0, 0)], &edges, &[0], &parameters).is_err());
        let broken = [AccessEdge {
            left: 0,
            right: 1,
            counts: [0; 4],
        }];
        assert!(evaluate(&nodes, &broken, &[0], &parameters).is_err());
        assert!(
            evaluate(
                &nodes,
                &edges,
                &[0],
                &Parameters {
                    gamma: 0.0,
                    ..parameters
                }
            )
            .is_err()
        );
        assert!(
            evaluate(
                &nodes,
                &edges,
                &[0],
                &Parameters {
                    line: 0,
                    ..parameters
                }
            )
            .is_err()
        );
        assert!(
            evaluate(
                &nodes,
                &edges,
                &[0],
                &Parameters {
                    g: f64::NAN,
                    ..parameters
                }
            )
            .is_err()
        );
        assert!(
            evaluate(
                &nodes,
                &edges,
                &[0],
                &Parameters {
                    g: f64::MAX,
                    ..parameters
                }
            )
            .is_ok()
        );
        let overflow = [AccessEdge {
            left: 0,
            right: 0,
            counts: [2, 0, 0, 0],
        }];
        assert!(
            evaluate(
                &nodes,
                &overflow,
                &[0],
                &Parameters {
                    g: f64::MAX,
                    ..parameters
                }
            )
            .is_err()
        );
    }

    #[test]
    fn same_line_counts_remain_exact_above_u64_and_float_precision() {
        let nodes = [access(0, 1), access(64, 1)];
        let edges = [
            AccessEdge {
                left: 0,
                right: 0,
                counts: [u64::MAX, 0, 0, 0],
            },
            AccessEdge {
                left: 1,
                right: 1,
                counts: [0, u64::MAX, 0, 0],
            },
        ];
        let score = evaluate(&nodes, &edges, &[0, 64], &Parameters::default()).unwrap();
        assert_eq!(score.same_line_alpha, u128::from(u64::MAX) * 2);
    }

    fn layout_input() -> ArrayInput {
        let original_fields = vec![
            FieldLayout {
                offset: 0,
                size: 16,
            },
            FieldLayout {
                offset: 16,
                size: 16,
            },
        ];
        let metadata = vec![
            FieldMetadata {
                name: "a".into(),
                type_name: Some("long[2]".into()),
            },
            FieldMetadata {
                name: "b".into(),
                type_name: Some("long[2]".into()),
            },
        ];
        let fields: Vec<_> = original_fields
            .iter()
            .zip(&metadata)
            .map(|(f, m)| array_layout::Field {
                name: m.name.clone(),
                offset: f.offset,
                size: f.size,
                type_name: m.type_name.clone(),
            })
            .collect();
        let layout = array_layout::construct(32, 6, 32, &fields, &BTreeSet::new(), 64).unwrap();
        ArrayInput {
            name: "arr".into(),
            bounds: vec![2, 3],
            instances: 6,
            base: 32,
            stride: 32,
            structure: "S".into(),
            original_fields,
            field_metadata: metadata,
            proposed: ProposedLayout {
                stride: 128,
                line: 64,
                fields: BTreeMap::from([
                    (
                        "a".into(),
                        FieldLayout {
                            offset: 64,
                            size: 16,
                        },
                    ),
                    (
                        "b".into(),
                        FieldLayout {
                            offset: 0,
                            size: 16,
                        },
                    ),
                ]),
            },
            nodes: vec![
                AccessNode {
                    field: 0,
                    indices: vec![1, 0],
                    member_delta: 4,
                    access_size: 4,
                    original_address: 132,
                },
                AccessNode {
                    field: 1,
                    indices: vec![0, 1],
                    member_delta: 0,
                    access_size: 8,
                    original_address: 80,
                },
            ],
            edges: vec![AccessEdge {
                left: 0,
                right: 1,
                counts: [0, 1, 0, 20],
            }],
            selected: ArrayDecision {
                order: vec![1, 0],
                layout,
                source_fields: fields,
                score: 5.0,
                action: "axis_permutation".into(),
                parameters: Parameters::default(),
                source_structure: "S".into(),
            },
            recorded_score: 2.1,
        }
    }

    #[test]
    fn mapping_preserves_member_delta_stride_and_selected_axis_order() {
        let input = layout_input();
        let fields: Vec<_> = input.proposed.fields.values().cloned().collect();
        assert_eq!(
            map_layout(&input, &[0, 1], 32, &input.original_fields).unwrap(),
            [132, 80]
        );
        assert_eq!(
            map_layout(&input, &[0, 1], 128, &fields).unwrap(),
            [484, 160]
        );
        assert_eq!(
            map_layout(&input, &[1, 0], 32, &input.original_fields).unwrap(),
            [68, 112]
        );
        assert_eq!(
            map_layout(&input, &[1, 0], 128, &fields).unwrap(),
            [228, 288]
        );
        assert!(map_layout(&input, &[0, 0], 128, &fields).is_err());
        assert!(map_layout(&input, &[1, 0], 64, &fields).is_err());
    }

    #[test]
    fn selected_strategy_is_replayed_and_combination_rescored() {
        let input = layout_input();
        let parameters = Parameters::default();
        let baseline = baseline(&input, &parameters).unwrap();
        let rows = comparison(&input, &parameters, &baseline);
        let totals: Vec<_> = rows
            .iter()
            .map(|row| match row {
                CandidateRow::Ready(c) => c.score.total,
                _ => panic!("valid fixture"),
            })
            .collect();
        assert_eq!(totals, [2.1, 2.1, 5.0, 2.1]);
        assert_eq!(recommendation(&rows, &baseline), 2);
        // No axes are generated by the resolver: changing the recorded choice changes replay.
        let mut changed = layout_input();
        changed.selected.order = vec![0, 1];
        changed.selected.score = 2.1;
        let rows = comparison(&changed, &parameters, &baseline);
        let CandidateRow::Ready(candidate) = &rows[2] else {
            panic!("selected layout")
        };
        assert_eq!(candidate.order, [0, 1]);
        assert_eq!(candidate.score.total, 2.1);
    }

    #[test]
    fn full_soa_combination_uses_selected_members_and_proposed_stream_order() {
        let mut input = layout_input();
        let split = BTreeSet::from(["a".into(), "b".into()]);
        input.selected.layout =
            array_layout::construct(32, 6, 32, &input.selected.source_fields, &split, 64).unwrap();
        input.selected.action = "full_soa".into();
        input.selected.order = vec![0, 1];
        input.selected.score = 2.1;
        let combined = combined_layout(&input).unwrap();
        assert_eq!(combined.organization(), "soa");
        assert_eq!(combined.split_fields, split);
        assert_eq!(combined.fields["b"].region, 0);
        assert_eq!(combined.fields["a"].region, 1);
        assert_eq!(combined.fields["a"].stride, 16);
        assert_eq!(combined.bytes, 192);
        assert_eq!(
            map_physical_layout(&input, &[0, 1], &combined).unwrap(),
            [180, 48]
        );
    }

    #[test]
    fn partial_soa_combination_retains_residual_slots_at_new_stride() {
        let mut input = layout_input();
        let split = BTreeSet::from(["a".into()]);
        input.selected.layout =
            array_layout::construct(32, 6, 32, &input.selected.source_fields, &split, 64).unwrap();
        input.selected.action = "partial_soa".into();
        let combined = combined_layout(&input).unwrap();
        assert_eq!(combined.split_fields, split);
        assert_eq!(combined.fields["a"].stride, 16);
        assert_eq!(combined.fields["b"].offset, 0);
        assert_eq!(combined.fields["b"].stride, 128);
    }

    #[test]
    fn selected_score_and_parameter_mismatch_are_explicit_failures() {
        let mut input = layout_input();
        let parameters = Parameters::default();
        let baseline = baseline(&input, &parameters).unwrap();
        input.selected.score = 100.0;
        let rows = comparison(&input, &parameters, &baseline);
        assert!(matches!(&rows[2],CandidateRow::Failed(error) if error.contains("复算不一致")));
        input.selected.parameters.g = 2.0;
        assert!(super::baseline(&input, &parameters).is_err());
    }

    #[test]
    fn recommendation_accepts_negative_improvement_and_prefers_single_strategy() {
        let input = layout_input();
        let candidate = |kind, total, bytes| {
            let mut layout = input.selected.layout.clone();
            layout.bytes = bytes;
            Candidate {
                kind,
                order: vec![0, 1],
                layout,
                score: Score {
                    total,
                    ..Score::default()
                },
            }
        };
        let baseline = Baseline {
            score: Score {
                total: -100.0,
                ..Score::default()
            },
            difference: 0.0,
            tolerance: 0.0001,
        };
        let rows = [
            CandidateRow::Ready(candidate(CandidateKind::Original, -100.0, 32)),
            CandidateRow::Ready(candidate(CandidateKind::Fields, -10.0, 128)),
            CandidateRow::Ready(candidate(CandidateKind::Axes, -10.0, 32)),
            CandidateRow::Ready(candidate(CandidateKind::Combined, -9.999999, 128)),
        ];
        assert_eq!(recommendation(&rows, &baseline), 2);
        assert_eq!(count_change(0, u128::MAX), format!("-{}", u128::MAX));
    }

    #[test]
    fn schema_three_replays_complete_layout_and_rejects_legacy_or_tampering() {
        let input = layout_input();
        let layout = input.selected.layout.to_json();
        let fields = array_layout::fields_json(&input.selected.source_fields);
        let mut document = serde_json::json!({
            "schema_version":3,"source":"graph.arr.dot","structure":"S","bounds":[2,3],
            "parameters":{"k":1.0,"g":15.0,"gamma":10.0,"line":64},
            "alignment":{"array_base":32,"base_mod_line":32,"element_stride":32,"line_size":64},
            "source_fields":fields,"action":"axis_permutation","axis_order":[1,0],"element_stride":32,
            "selected_fields":[],"physical_layout":layout,"selected_score":5.0,"current_score":2.1,
            "candidates":[{"action":"keep","score":2.1},
                {"action":"axis_permutation","score":5.0,"edges":1,"axis_order":[1,0],"physical_layout":layout}]
        });
        let (selected, baseline, line) =
            decision_value(&document, "arr", &[2, 3], 32, 32, 1).unwrap();
        assert_eq!(selected.layout, input.selected.layout);
        assert_eq!(selected.order, [1, 0]);
        assert_eq!(baseline, 2.1);
        assert_eq!(line, 64);
        document["schema_version"] = serde_json::json!(2);
        assert!(decision_value(&document, "arr", &[2, 3], 32, 32, 1).is_err());
        document["schema_version"] = serde_json::json!(3);
        document["selected_fields"] = serde_json::json!([".a"]);
        assert!(decision_value(&document, "arr", &[2, 3], 32, 32, 1).is_err());
        document["selected_fields"] = serde_json::json!([]);
        document["physical_layout"]["regions"][0]["bytes"] = serde_json::json!(1);
        assert!(decision_value(&document, "arr", &[2, 3], 32, 32, 1).is_err());
    }
}
