use regex::Regex;
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::env;
use std::fs;
use std::path::{Path, PathBuf};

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
fn array_indices(label: &str, array: &str, bounds: &[u64]) -> Result<Vec<u64>> {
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
    Ok(indices)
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
    }
    validate_nonoverlap(&fields)?;
    Ok(Structure {
        name,
        fields,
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
struct ArrayInput {
    name: String,
    bounds: Vec<u64>,
    instances: u64,
    base: u64,
    stride: u64,
    structure: String,
    original_fields: Vec<FieldLayout>,
    proposed: ProposedLayout,
    nodes: Vec<AccessNode>,
    edges: Vec<AccessEdge>,
    axis_orders: Vec<Vec<usize>>,
    recorded_score: f64,
}

fn json_number(value: &Value, key: &str) -> Result<u64> {
    value
        .get(key)
        .and_then(Value::as_u64)
        .ok_or_else(|| format!("JSON 缺少有效整数 {key}"))
}

fn decision(
    path: &Path,
    name: &str,
    bounds: &[u64],
    base: u64,
    stride: u64,
    edge_count: usize,
) -> Result<(Vec<Vec<usize>>, f64, u64)> {
    let value: Value = serde_json::from_str(&read_text(path)?)
        .map_err(|error| format!("JSON 解析失败：{error}"))?;
    if json_number(&value, "schema_version")? != 2 {
        return Err("仅支持 decision schema_version=2".into());
    }
    let source = value
        .get("source")
        .and_then(Value::as_str)
        .ok_or("decision 缺少 source")?;
    let expected_source = format!("graph.{name}.dot");
    if Path::new(source).file_name().and_then(|name| name.to_str())
        != Some(expected_source.as_str())
    {
        return Err("decision source 与数组图不匹配".into());
    }
    let score = value
        .get("current_score")
        .and_then(Value::as_f64)
        .filter(|score| score.is_finite())
        .ok_or("decision 缺少有效 current_score")?;
    let alignment = value
        .get("alignment")
        .ok_or("结构体数组 decision 缺少 alignment")?;
    if json_number(alignment, "array_base")? != base
        || json_number(alignment, "element_stride")? != stride
    {
        return Err("decision 的原始基址或步长与数组图不一致".into());
    }
    let line = json_number(alignment, "line_size")?;
    if line == 0 || json_number(alignment, "base_mod_line")? != base % line {
        return Err("decision 缓存行或基址余数不一致".into());
    }
    let candidates = value
        .get("candidates")
        .and_then(Value::as_array)
        .ok_or("decision 缺少 candidates")?;
    let mut orders = BTreeSet::new();
    let mut baseline = false;
    for candidate in candidates {
        let order: Vec<usize> = candidate
            .get("axis_order")
            .and_then(Value::as_array)
            .ok_or("候选缺少 axis_order")?
            .iter()
            .map(|index| {
                index
                    .as_u64()
                    .and_then(|index| usize::try_from(index).ok())
                    .ok_or("无效轴编号".into())
            })
            .collect::<Result<_>>()?;
        let distinct: BTreeSet<_> = order.iter().copied().collect();
        if order.len() != bounds.len()
            || distinct.len() != bounds.len()
            || distinct.iter().copied().ne(0..bounds.len())
        {
            return Err("候选轴序不是维度编号的完整排列".into());
        }
        if json_number(candidate, "edges")? != edge_count as u64 {
            return Err("候选边数与数组图不一致".into());
        }
        if candidate.get("action").and_then(Value::as_str) == Some("keep") {
            if baseline
                || order.iter().copied().ne(0..bounds.len())
                || json_number(candidate, "element_stride")? != stride
            {
                return Err("原布局候选重复或轴序、步长不一致".into());
            }
            let current = candidate
                .get("score")
                .and_then(Value::as_f64)
                .ok_or("原布局候选缺少 score")?;
            if !current.is_finite() || (current - score).abs() > 1e-6 * score.abs().max(1.0) {
                return Err("decision 内部基线分数不一致".into());
            }
            baseline = true;
        }
        orders.insert(order);
    }
    if !baseline {
        return Err("decision 缺少原布局候选".into());
    }
    Ok((orders.into_iter().collect(), score, line))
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
    for (label, attributes) in &graph.nodes {
        if dimensions(required(attributes, "dims")?)? != bounds
            || number(attributes, "base_address")? != base
            || positive(attributes, "elem_size")? != stride
        {
            return Err(format!("节点 {label} 的维度、基址或元素步长不一致"));
        }
        array_indices(label, name, &bounds)?;
        let field = required(attributes, "field")?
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
        let indices = array_indices(label, name, &bounds)?;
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
    let (axis_orders, recorded_score, line) = decision(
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
    Ok(ArrayInput {
        name: name.to_string(),
        bounds,
        instances,
        base,
        stride,
        structure: structure.name.clone(),
        original_fields: structure.fields.values().cloned().collect(),
        proposed,
        nodes,
        edges,
        axis_orders,
        recorded_score,
    })
}

struct Options {
    directory: PathBuf,
    k: f64,
    g: f64,
    gamma: f64,
    line: u64,
}

fn options() -> Result<Option<Options>> {
    let mut options = Options {
        directory: PathBuf::from("."),
        k: 1.0,
        g: 15.0,
        gamma: 10.0,
        line: 64,
    };
    let mut arguments = env::args().skip(1);
    let mut directory_seen = false;
    while let Some(argument) = arguments.next() {
        match argument.as_str() {
            "-h" | "--help" => {
                println!(
                    "Usage: conflict_resolver [directory] [--k N] [--g N] [--gamma N] [--line N]\n当前阶段仅校验输入并显示摘要，不计算分数或推荐。"
                );
                return Ok(None);
            }
            "--k" | "--g" | "--gamma" | "--line" => {
                let value = arguments
                    .next()
                    .ok_or_else(|| format!("{argument} 缺少参数"))?;
                if argument == "--line" {
                    options.line = value.parse().map_err(|_| "--line 必须为正整数")?;
                    if options.line == 0 {
                        return Err("--line 必须为正整数".into());
                    }
                } else {
                    let value: f64 = value
                        .parse()
                        .map_err(|_| format!("{argument} 必须为有限数值"))?;
                    if !value.is_finite() || value < 0.0 || (argument == "--gamma" && value == 0.0)
                    {
                        return Err(format!("{argument} 无效：k/g 不得为负，gamma 必须大于零"));
                    }
                    match argument.as_str() {
                        "--k" => options.k = value,
                        "--g" => options.g = value,
                        _ => options.gamma = value,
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
        "  输入校验通过：{} 个访问节点，{} 条边；合法轴序：{:?}",
        input.nodes.len(),
        input.edges.len(),
        input.axis_orders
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
    // Keep the prepared numeric representation visible without evaluating a candidate.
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
        "  非零计数边：{}；自环边：{}；已有 current_score：{}（尚未复算）",
        weighted_edges, self_edges, input.recorded_score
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
        "conflict_resolver：输入校验阶段（k={}，g={}，gamma={}，line={}）",
        options.k, options.g, options.gamma, options.line
    );
    let mut ready = 0;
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
                if input.proposed.line != options.line {
                    return Err("命令行 line 与输入产物不一致".into());
                }
                Ok(Some(input))
            });
        match result {
            Ok(Some(input)) => {
                summary(&input);
                ready += 1;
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
    println!("\n校验通过：{ready}；不可评价：{failed}；跳过基本类型数组：{skipped}");
    println!(
        "尚未评分或产生推荐；旧产物未记录 k/g/gamma，现阶段无法证明参数一致或来自同一次运行。"
    );
    // A bad array is reported independently; other arrays still produce their summaries.
    if failed > 0 {
        return Err("部分数组输入校验失败".into());
    }
    if ready == 0 {
        return Err("没有找到可校验的结构体数组 decision 产物".into());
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
        assert_eq!(array_indices("a[0].member[2]", "a", &[1]).unwrap(), [0]);
        assert!(array_indices("a[1].member[2]", "a", &[1]).is_err());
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
}
