use regex::Regex;
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::env;
use std::fs::File;
use std::io::{BufReader, Read, Write};
use std::path::Path;
#[path = "../../array_layout.rs"]
mod array_layout;
#[path = "../../type_layout.rs"]
mod type_layout;
use array_layout::{Field, Layout};
use serde_json::json;

#[derive(Debug, Clone)]
struct ParsedNode {
    name: String,
    base: String,
    indices: Vec<u64>,
    suffix: String,
    offset: u64,
    dims: Vec<u64>,
    elem_size: u64,
    byte_size: u64,
    base_address: u64,
    field: String,
    field_offset: u64,
    field_size: u64,
}

fn orig_linear_index(indices: &[u64], bounds: &[u64]) -> u64 {
    let mut idx = 0;
    let mut multiplier = 1;
    for (i, b) in indices.iter().rev().zip(bounds.iter().rev()) {
        idx += i * multiplier;
        multiplier *= b;
    }
    idx
}

fn hyp_linear_index(indices: &[u64], bounds: &[u64], dim_k: usize) -> u64 {
    let mut perm_indices = Vec::new();
    let mut perm_bounds = Vec::new();
    for d in 0..indices.len() {
        if d != dim_k {
            perm_indices.push(indices[d]);
            perm_bounds.push(bounds[d]);
        }
    }
    perm_indices.push(indices[dim_k]);
    perm_bounds.push(bounds[dim_k]);
    orig_linear_index(&perm_indices, &perm_bounds)
}

struct Edge {
    u: String,
    v: String,
    a: f64,
    b: f64,
    same_line: u64,
    cross_line: u64,
}

struct EvaluatedCandidate {
    name: String,
    action: String,
    dimension: Option<usize>,
    field: Option<String>,
    score: f64,
    edge_count: usize,
    axis_order: Vec<usize>,
    element_stride: u64,
    field_stride: Option<u64>,
    layout: Option<Layout>,
}

fn complete_fields(
    path: &Path,
    nodes: &HashMap<String, ParsedNode>,
    stride: u64,
) -> Result<(String, Vec<Field>), String> {
    let directory = path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    let declaration = Regex::new(r#"(?m)^\s*"([^"]+)"\s*\[([^\n]*)\];"#).unwrap();
    let declaration_start = Regex::new(r#"(?m)^\s*"[^"]+"\s*\["#).unwrap();
    let attribute =
        Regex::new(r#"(?:^|[,\s])([a-zA-Z_][a-zA-Z_0-9]*)=(?:"([^"]*)"|([0-9]+))"#).unwrap();
    let base = nodes.values().next().ok_or("empty array")?.base_address;
    let mut matches = Vec::new();
    for entry in std::fs::read_dir(directory).map_err(|e| e.to_string())? {
        let path = entry.map_err(|e| e.to_string())?.path();
        let Some(name) = path
            .file_name()
            .and_then(|s| s.to_str())
            .and_then(|s| s.strip_prefix("graph."))
            .and_then(|s| s.strip_suffix(".fields.dot"))
        else {
            continue;
        };
        let text = std::fs::read_to_string(&path).map_err(|e| e.to_string())?;
        if !text.trim_start().starts_with("graph ")
            || !text.trim_end().ends_with('}')
            || declaration.captures_iter(&text).count()
                != declaration_start.find_iter(&text).count()
        {
            continue;
        }
        let mut fields = BTreeMap::new();
        let mut valid = true;
        for declaration in declaration.captures_iter(&text) {
            let Some(field_name) = declaration[1].strip_prefix(&format!("{name}::")) else {
                valid = false;
                break;
            };
            let mut attributes = HashMap::new();
            for c in attribute.captures_iter(&declaration[2]) {
                if attributes
                    .insert(
                        c[1].to_string(),
                        c.get(2).or_else(|| c.get(3)).unwrap().as_str().to_string(),
                    )
                    .is_some()
                {
                    valid = false;
                    break;
                }
            }
            if !valid {
                break;
            }
            let number = |key: &str| attributes.get(key).and_then(|v| v.parse::<u64>().ok());
            let (Some(offset), Some(size)) = (number("offset"), number("size")) else {
                valid = false;
                break;
            };
            if attributes.get("field").map(String::as_str)
                != Some(format!(".{field_name}").as_str())
                || number("field_offset") != Some(offset)
                || number("field_size") != Some(size)
                || number("array_base").is_some_and(|v| v != base)
                || number("array_elem_size").is_some_and(|v| v != stride)
            {
                valid = false;
                break;
            }
            let field = Field {
                name: field_name.into(),
                offset,
                size,
                type_name: attributes.get("type").cloned(),
            };
            if fields.insert(field_name.to_string(), field).is_some() {
                valid = false;
                break;
            }
        }
        let fields: Vec<_> = fields.into_values().collect();
        if !valid || array_layout::validate_fields(&fields, stride).is_err() {
            continue;
        }
        if nodes.values().all(|n| {
            fields.iter().any(|f| {
                n.field == format!(".{}", f.name)
                    && f.offset == n.field_offset
                    && f.size == n.field_size
            })
        }) {
            matches.push((name.to_string(), fields));
        }
    }
    if matches.len() != 1 {
        return Err(format!(
            "expected one complete structure field graph, matched {}",
            matches.len()
        ));
    }
    Ok(matches.remove(0))
}

fn mapped_candidate(
    nodes: &HashMap<String, ParsedNode>,
    edges: &[Edge],
    bounds: &[u64],
    order: &[usize],
    layout: Layout,
    k: f64,
    g: f64,
    gamma: f64,
    line: u64,
) -> Result<EvaluatedCandidate, String> {
    let mut addresses = HashMap::new();
    for (name, node) in nodes {
        let field = node.field.strip_prefix('.').ok_or("missing member name")?;
        let delta = node
            .offset
            .checked_sub(node.field_offset)
            .ok_or("member offset underflow")?;
        if array_layout::add(delta, node.byte_size)? > node.field_size {
            return Err("member access overrun".into());
        }
        let mut linear = 0u64;
        for &axis in order {
            if node.indices[axis] >= bounds[axis] {
                return Err("array index out of bounds".into());
            }
            linear = linear
                .checked_mul(bounds[axis])
                .and_then(|v| v.checked_add(node.indices[axis]))
                .ok_or("linear index overflow")?;
        }
        let address = layout.address(field, linear, delta)?;
        array_layout::add(address, node.byte_size)?;
        addresses.insert(name.as_str(), address);
    }
    let (score, edge_count) = score_candidate(nodes, edges, line, k, g, gamma, |n| {
        addresses[n.name.as_str()]
    });
    if !score.is_finite() {
        return Err("nonfinite candidate score".into());
    }
    let split: Vec<_> = layout
        .split_fields
        .iter()
        .map(|s| format!(".{s}"))
        .collect();
    let field = if split.len() == 1 {
        Some(split[0].clone())
    } else {
        None
    };
    let field_stride = field
        .as_ref()
        .map(|f| layout.fields[f.trim_start_matches('.')].stride);
    let action = match layout.organization() {
        "soa" => "full_soa",
        "partial_soa" => "partial_soa",
        _ => "axis_permutation",
    };
    let element_stride = layout
        .fields
        .iter()
        .find(|(name, _)| !layout.split_fields.contains(*name))
        .map(|(_, p)| p.stride)
        .unwrap_or(0);
    Ok(EvaluatedCandidate {
        name: format!("{}:{:?}:{order:?}", action, layout.split_fields),
        action: action.into(),
        dimension: None,
        field,
        score,
        edge_count,
        axis_order: order.to_vec(),
        element_stride,
        field_stride,
        layout: Some(layout),
    })
}

fn better_index(
    candidates: &[EvaluatedCandidate],
    indices: &[usize],
    tolerance: f64,
) -> Option<usize> {
    let maximum = indices
        .iter()
        .map(|&i| candidates[i].score)
        .max_by(f64::total_cmp)?;
    indices
        .iter()
        .copied()
        .filter(|&i| maximum - candidates[i].score <= tolerance)
        .min_by(|&a, &b| {
            let key = |i: usize| {
                let c = &candidates[i];
                (
                    c.layout.as_ref().map_or(u64::MAX, |l| l.bytes),
                    c.layout.as_ref().map_or(0, |l| l.split_fields.len()),
                    &c.axis_order,
                    &c.name,
                )
            };
            key(a).cmp(&key(b))
        })
}

// Evaluate all singleton seeds, greedily add the best improving member, and
// always include full SoA. Subsets and axis orders are cached, not searched twice.
fn split_candidates(
    candidates: &mut Vec<EvaluatedCandidate>,
    nodes: &HashMap<String, ParsedNode>,
    edges: &[Edge],
    bounds: &[u64],
    orders: &[Vec<usize>],
    fields: &[Field],
    base: u64,
    stride: u64,
    k: f64,
    g: f64,
    gamma: f64,
    line: u64,
) -> Result<(), String> {
    let instances = bounds
        .iter()
        .try_fold(1u64, |a, b| a.checked_mul(*b))
        .ok_or("instance count overflow")?;
    let all: BTreeSet<_> = fields.iter().map(|f| f.name.clone()).collect();
    let tolerance = 1e-6
        * candidates
            .iter()
            .find(|c| c.action == "keep")
            .ok_or("missing baseline")?
            .score
            .abs()
            .max(1.0);
    let mut visited = BTreeSet::new();
    let mut evaluate_set = |set: &BTreeSet<String>,
                            candidates: &mut Vec<EvaluatedCandidate>|
     -> Result<Vec<usize>, String> {
        if !visited.insert(set.clone()) {
            return Ok(candidates
                .iter()
                .enumerate()
                .filter(|(_, c)| c.layout.as_ref().is_some_and(|l| l.split_fields == *set))
                .map(|(i, _)| i)
                .collect());
        }
        let layout = array_layout::construct(base, instances, stride, fields, set, line)?;
        let mut ids = Vec::new();
        for order in orders {
            ids.push(candidates.len());
            candidates.push(mapped_candidate(
                nodes,
                edges,
                bounds,
                order,
                layout.clone(),
                k,
                g,
                gamma,
                line,
            )?);
        }
        Ok(ids)
    };
    let mut singles = Vec::new();
    for field in fields {
        singles.extend(evaluate_set(
            &BTreeSet::from([field.name.clone()]),
            candidates,
        )?);
    }
    evaluate_set(&all, candidates)?;
    let mut current =
        better_index(candidates, &singles, tolerance).ok_or("missing singleton candidates")?;
    loop {
        let selected = candidates[current]
            .layout
            .as_ref()
            .ok_or("missing split layout")?
            .split_fields
            .clone();
        if selected.len() == all.len() {
            break;
        }
        let mut expansions = Vec::new();
        for name in all.difference(&selected) {
            let mut next = selected.clone();
            next.insert(name.clone());
            expansions.extend(evaluate_set(&next, candidates)?);
        }
        let next =
            better_index(candidates, &expansions, tolerance).ok_or("missing greedy extension")?;
        if candidates[next].score <= candidates[current].score + tolerance {
            break;
        }
        current = next;
    }
    Ok(())
}

fn ordered_index(n: &ParsedNode, bounds: &[u64], order: &[usize]) -> u64 {
    order
        .iter()
        .fold(0, |index, &dim| index * bounds[dim] + n.indices[dim])
}

fn candidate_orders(dimensions: usize) -> Vec<Vec<usize>> {
    let current: Vec<usize> = (0..dimensions).collect();
    let mut orders = vec![current.clone()];
    for axis in 0..dimensions {
        let rest: Vec<usize> = current.iter().copied().filter(|&d| d != axis).collect();
        for order in [
            std::iter::once(axis).chain(rest.iter().copied()).collect(),
            rest.into_iter().chain(std::iter::once(axis)).collect(),
        ] {
            if !orders.contains(&order) {
                orders.push(order);
            }
        }
    }
    orders
}

fn score_candidate<F>(
    nodes: &HashMap<String, ParsedNode>,
    edges: &[Edge],
    memoryline: u64,
    locality_gain: f64,
    sharing_cost: f64,
    remote_divisor: f64,
    address: F,
) -> (f64, usize)
where
    F: Fn(&ParsedNode) -> u64,
{
    let mut score = 0.0;
    let mut count = 0usize;
    for edge in edges {
        let (Some(u), Some(v)) = (nodes.get(&edge.u), nodes.get(&edge.v)) else {
            continue;
        };
        let u_addr = address(u);
        let v_addr = address(v);
        let same_line = u_addr / memoryline <= (v_addr + v.byte_size - 1) / memoryline
            && v_addr / memoryline <= (u_addr + u.byte_size - 1) / memoryline;
        score += if same_line {
            locality_gain * edge.b - sharing_cost * edge.a
        } else {
            locality_gain * (edge.a + edge.b) / remote_divisor
        };
        count += 1;
    }
    (score, count)
}

fn align_up(value: u64, alignment: u64) -> u64 {
    array_layout::align_up(value, alignment).unwrap_or_else(|error| {
        eprintln!("Error: {error}");
        std::process::exit(1);
    })
}

fn main() {
    let args: Vec<String> = env::args().collect();
    if args.len() < 6 {
        eprintln!("Usage: summarier <dot_file> <alpha> <beta> <gamma> <memoryline>");
        std::process::exit(1);
    }

    let dot_file = &args[1];
    let alpha_cli: f64 = args[2].parse().unwrap_or(1.0);
    let beta_cli: f64 = args[3].parse().unwrap_or(1.0);
    let gamma_cli: f64 = args[4].parse().unwrap_or(1.0);
    let memoryline: u64 = args[5].parse().unwrap_or(64);
    if memoryline == 0
        || !gamma_cli.is_finite()
        || gamma_cli <= 0.0
        || !alpha_cli.is_finite()
        || !beta_cli.is_finite()
        || alpha_cli < 0.0
        || beta_cli < 0.0
    {
        eprintln!("Error: invalid scoring parameters");
        std::process::exit(1);
    }

    let file = match File::open(dot_file) {
        Ok(f) => f,
        Err(e) => {
            eprintln!("Error opening file '{}': {}", dot_file, e);
            std::process::exit(1);
        }
    };
    let mut reader = BufReader::new(file);

    let mut file_content = String::new();
    let _ = reader.read_to_string(&mut file_content);

    let node_re = Regex::new(r#"^\s*"([^"]+)"\s*\[.*?\boffset=(\d+).*\];"#).unwrap();
    // Use multi-line regex for edges
    let edge_re = Regex::new(
        r#""([^"]+)"\s*--\s*"([^"]+)"\s*\[[^\]]*?label="\(([\d\.]+),([\d\.]+)\)"(?:[^\]]*?count1=(\d+))?(?:[^\]]*?count2=(\d+))?"#,
    )
    .unwrap();
    let name_re = Regex::new(r#"^([^\[]+)((?:\[\d+\])+)(.*)$"#).unwrap();
    let dims_re = Regex::new(r#"dims="([0-9,]+)""#).unwrap();
    let elem_re = Regex::new(r#"elem_size=(\d+)"#).unwrap();
    let size_re = Regex::new(r"(?:^|[, ])size=(\d+)").unwrap();
    let base_re = Regex::new(r"base_address=(\d+)").unwrap();
    let field_re = Regex::new(r#"(?:^|[, ])field="([^"]+)""#).unwrap();
    let field_offset_re = Regex::new(r"field_offset=(\d+)").unwrap();
    let field_size_re = Regex::new(r"field_size=(\d+)").unwrap();
    let type_re = Regex::new(r#"type="([^"]+)""#).unwrap();

    let mut nodes: HashMap<String, ParsedNode> = HashMap::new();
    let mut edges = Vec::new();

    for line in file_content.lines() {
        if let Some(caps) = node_re.captures(line) {
            let name = caps[1].to_string();
            let offset: u64 = caps[2].parse().unwrap_or(0);
            let mut dims: Vec<u64> = Vec::new();
            if let Some(dc) = dims_re.captures(line) {
                for token in dc[1].split(',') {
                    if let Ok(value) = token.parse::<u64>() {
                        dims.push(value);
                    }
                }
            }
            let elem_size: u64 = elem_re
                .captures(line)
                .map(|c| c[1].parse::<u64>().unwrap_or(0))
                .unwrap_or(0);
            let byte_size = size_re
                .captures(line)
                .and_then(|c| c[1].parse().ok())
                .or_else(|| {
                    type_re
                        .captures(line)
                        .and_then(|c| type_layout::type_layout(&c[1]).map(|l| l.0))
                })
                .unwrap_or(0);
            let base_address = base_re
                .captures(line)
                .and_then(|c| c[1].parse().ok())
                .unwrap_or(0);

            if let Some(name_caps) = name_re.captures(&name) {
                let base = name_caps[1].to_string();
                let brackets = name_caps[2].to_string();
                let suffix = name_caps[3].to_string();
                let field = field_re
                    .captures(line)
                    .map(|c| c[1].to_string())
                    .unwrap_or_else(|| suffix.clone());
                let field_offset = field_offset_re
                    .captures(line)
                    .and_then(|c| c[1].parse().ok())
                    .unwrap_or(offset);
                let field_size = field_size_re
                    .captures(line)
                    .and_then(|c| c[1].parse().ok())
                    .unwrap_or(byte_size);

                let mut indices = Vec::new();
                for part in brackets.split('[') {
                    if let Some(idx_str) = part.strip_suffix(']') {
                        if let Ok(idx) = idx_str.parse::<u64>() {
                            indices.push(idx);
                        }
                    }
                }

                nodes.insert(
                    name.clone(),
                    ParsedNode {
                        name,
                        base,
                        indices,
                        suffix,
                        offset,
                        dims,
                        elem_size,
                        byte_size,
                        base_address,
                        field,
                        field_offset,
                        field_size,
                    },
                );
            }
        }
    }

    for caps in edge_re.captures_iter(&file_content) {
        let u = caps[1].to_string();
        let v = caps[2].to_string();
        let a: f64 = caps[3].parse().unwrap_or(0.0);
        let b: f64 = caps[4].parse().unwrap_or(0.0);
        let same_line: u64 = caps
            .get(5)
            .and_then(|m| m.as_str().parse::<u64>().ok())
            .unwrap_or(0);
        let cross_line: u64 = caps
            .get(6)
            .and_then(|m| m.as_str().parse::<u64>().ok())
            .unwrap_or(0);
        edges.push(Edge {
            u,
            v,
            a,
            b,
            same_line,
            cross_line,
        });
    }

    if nodes.is_empty() {
        eprintln!("Error: No array nodes matched in the dot file.");
        std::process::exit(1);
    }

    let edge_head_re = Regex::new(r#"(?m)^\s*"[^"]+"\s*--\s*"[^"]+"\s*\["#).unwrap();
    let k_edges = edge_head_re.find_iter(&file_content).count();
    let m_edges = edges.len();
    if m_edges < k_edges {
        eprintln!(
            "Error: 边读取失败 -- '{}' 中有 {} 条边, 只解析出 {} 条。DOT 属性格式可能已变更 (label 写法或属性顺序)。",
            dot_file, k_edges, m_edges
        );
        std::process::exit(1);
    }
    if k_edges == 0 && nodes.len() > 1 {
        eprintln!(
            "Warning: '{}' 中没有边 (节点 {} 个), 图本身可能是空的。",
            dot_file,
            nodes.len()
        );
    }
    println!("[edges] {}: parsed {}/{}", dot_file, m_edges, k_edges);

    // Determine the target array base name from the filename
    // e.g., graph.global_2d.dot -> global_2d
    // or aaa.arr.dot -> aaa.arr
    let path = Path::new(dot_file);
    let file_stem = path.file_stem().and_then(|s| s.to_str()).unwrap_or("");
    let target_base = if file_stem.starts_with("graph.") {
        file_stem
            .strip_prefix("graph.")
            .unwrap_or(file_stem)
            .to_string()
    } else {
        file_stem.to_string()
    };

    // Retain only nodes that match the target base
    nodes.retain(|_, n| n.base == target_base);

    if nodes.is_empty() {
        eprintln!(
            "Error: No nodes matched the target base name '{}' derived from filename '{}'.",
            target_base, file_stem
        );
        std::process::exit(1);
    }

    let num_dims = nodes.values().next().unwrap().indices.len();
    let array_dims = num_dims;

    for n in nodes.values() {
        if n.indices.len() != num_dims {
            eprintln!(
                "Error: Inconsistent dimensions among nodes (expected {}, found {} for {}).",
                num_dims,
                n.indices.len(),
                n.name
            );
            std::process::exit(1);
        }
    }

    if num_dims == 0 {
        eprintln!("Error: Number of dimensions is 0. Not an array dot file.");
        std::process::exit(1);
    }

    // Prefer the dimensions declared by the producer. Observed maxima are only a
    // fallback: a run may not touch every index, which silently changes the stride
    // of that dimension and therefore flips same-line verdicts.
    let mut declared: Vec<u64> = Vec::new();
    for n in nodes.values() {
        if n.dims.is_empty() {
            continue;
        }
        if declared.is_empty() {
            declared = n.dims.clone();
        } else if declared != n.dims {
            eprintln!("Error: inconsistent declared dims in '{}'.", dot_file);
            std::process::exit(1);
        }
    }
    let mut bounds = if declared.len() == num_dims {
        declared.clone()
    } else {
        if !declared.is_empty() {
            eprintln!(
                "Warning: declared dims ({}) do not match node dims ({}); using observed maxima.",
                declared.len(),
                num_dims
            );
        }
        let mut observed = vec![0; num_dims];
        for n in nodes.values() {
            for (d, &idx) in n.indices.iter().enumerate() {
                if idx + 1 > observed[d] {
                    observed[d] = idx + 1;
                }
            }
        }
        observed
    };

    let mut struct_size = 0;
    let mut found_size = false;

    // Prefer the element stride declared by the producer. Deriving it from an
    // arbitrary node pair is HashMap-order dependent, and wrong whenever that pair
    // differs in more than the innermost dimension.
    for n in nodes.values() {
        if n.elem_size > 0 {
            struct_size = n.elem_size;
            found_size = true;
            break;
        }
    }

    for n1 in nodes.values() {
        if found_size {
            break;
        }
        for n2 in nodes.values() {
            if n1.suffix == n2.suffix {
                let idx1 = orig_linear_index(&n1.indices, &bounds);
                let idx2 = orig_linear_index(&n2.indices, &bounds);
                if idx1 != idx2 {
                    let diff_offset = if n1.offset > n2.offset {
                        n1.offset - n2.offset
                    } else {
                        n2.offset - n1.offset
                    };
                    let diff_idx = if idx1 > idx2 {
                        idx1 - idx2
                    } else {
                        idx2 - idx1
                    };
                    struct_size = diff_offset / diff_idx;
                    found_size = true;
                    break;
                }
            }
        }
        if found_size {
            break;
        }
    }

    if !found_size {
        struct_size = 1;
    }

    for n in nodes.values_mut() {
        if n.suffix.is_empty() && n.elem_size > 0 {
            n.byte_size = n.elem_size;
        }
        if n.byte_size == 0 {
            eprintln!("Error: missing field size for '{}'", n.name);
            std::process::exit(1);
        }
    }
    let mut suffix_offsets: HashMap<String, u64> = HashMap::new();
    for n in nodes.values_mut() {
        let orig_idx = orig_linear_index(&n.indices, &bounds);
        // New producers emit offsets relative to one array element.  Accept old
        // DOT files too, where offset was relative to the array base.
        let suffix_offset = if n.offset < struct_size {
            n.offset
        } else {
            n.offset.saturating_sub(orig_idx * struct_size)
        };
        n.offset = suffix_offset;
        if n.field_offset >= struct_size {
            n.field_offset = n.field_offset.saturating_sub(orig_idx * struct_size);
        }
        if let Some(previous) = suffix_offsets.insert(n.suffix.clone(), suffix_offset) {
            if previous != suffix_offset {
                eprintln!(
                    "Error: inconsistent relative offset for suffix '{}' in '{}'.",
                    n.suffix, dot_file
                );
                std::process::exit(1);
            }
        }
    }

    let mut unique_suffixes: Vec<String> = suffix_offsets.keys().cloned().collect();
    unique_suffixes.sort_by_key(|s| (suffix_offsets[s], s.clone()));

    let mut num_dims = array_dims;
    let has_struct_dim = unique_suffixes.len() > 1;

    if has_struct_dim {
        num_dims += 1;
        bounds.push(unique_suffixes.len() as u64);

        // Add suffix index to each node's indices
        for n in nodes.values_mut() {
            let suffix_idx = unique_suffixes.iter().position(|s| s == &n.suffix).unwrap() as u64;
            n.indices.push(suffix_idx);
        }
    }

    let mut w_sums = vec![0.0; num_dims];
    let mut pair_counts = vec![0usize; num_dims];

    for dim_k in 0..num_dims {
        let mut dim_w = 0.0;
        let mut dim_n = 0usize;

        for edge in &edges {
            let u = match nodes.get(&edge.u) {
                Some(n) => n,
                None => continue,
            };
            let v = match nodes.get(&edge.v) {
                Some(n) => n,
                None => continue,
            };

            // If we didn't add a struct dimension, suffixes must still match
            if !has_struct_dim && u.suffix != v.suffix {
                continue;
            }

            let mut valid = true;
            for d in 0..num_dims {
                if d == dim_k {
                    let diff = if u.indices[d] > v.indices[d] {
                        u.indices[d] - v.indices[d]
                    } else {
                        v.indices[d] - u.indices[d]
                    };
                    if diff != 1 {
                        valid = false;
                        break;
                    }
                } else {
                    if u.indices[d] != v.indices[d] {
                        valid = false;
                        break;
                    }
                }
            }

            if valid {
                let layout_offset = |n: &ParsedNode| -> u64 {
                    let array_indices = &n.indices[..array_dims];
                    let array_bounds = &bounds[..array_dims];
                    let array_idx = if dim_k < array_dims {
                        hyp_linear_index(array_indices, array_bounds, dim_k)
                    } else {
                        orig_linear_index(array_indices, array_bounds)
                    };
                    let suffix_offset = *suffix_offsets.get(&n.suffix).unwrap_or(&0);
                    n.base_address + array_idx * struct_size + suffix_offset
                };
                let hyp_off_u = layout_offset(u);
                let hyp_off_v = layout_offset(v);

                let same_line = hyp_off_u / memoryline
                    <= (hyp_off_v + v.byte_size - 1) / memoryline
                    && hyp_off_v / memoryline <= (hyp_off_u + u.byte_size - 1) / memoryline;

                let w = if same_line {
                    alpha_cli * edge.b - beta_cli * edge.a
                } else {
                    alpha_cli * (edge.a + edge.b) / gamma_cli
                };
                dim_w += w;
                dim_n += 1;
            }
        }
        pair_counts[dim_k] = dim_n;
        w_sums[dim_k] = if dim_n > 0 { dim_w / dim_n as f64 } else { 0.0 };
    }

    let out_file = dot_file.replace(".dot", ".txt");
    if let Ok(mut f) = File::create(out_file) {
        for dim_k in 0..num_dims {
            if has_struct_dim && dim_k + 1 == num_dims {
                let _ = writeln!(
                    f,
                    "dim{} {} {} size={} field",
                    dim_k, w_sums[dim_k], pair_counts[dim_k], bounds[dim_k]
                );
            } else {
                let _ = writeln!(
                    f,
                    "dim{} {} {} size={}",
                    dim_k, w_sums[dim_k], pair_counts[dim_k], bounds[dim_k]
                );
            }
        }
    }

    // Evolver: materialise candidate address functions, feed every graph edge
    // through each layout, and choose only a positive improvement over the
    // current layout.  Per-dimension neighbour averages above remain useful
    // diagnostics, but no longer make the final decision.
    let current_dim = num_dims - 1;
    let array_bounds = &bounds[..array_dims];
    let mut candidates: Vec<EvaluatedCandidate> = Vec::new();
    let orders = candidate_orders(array_dims);
    let is_struct_array = nodes.values().any(|n| n.field.starts_with('.'));
    let source = if is_struct_array {
        Some(
            complete_fields(Path::new(dot_file), &nodes, struct_size).unwrap_or_else(|error| {
                eprintln!("Error: complete field input: {error}");
                std::process::exit(1);
            }),
        )
    } else {
        None
    };
    let array_base = nodes.values().next().unwrap().base_address;
    let instances = array_bounds
        .iter()
        .try_fold(1u64, |a, b| a.checked_mul(*b))
        .unwrap_or_else(|| {
            eprintln!("Error: array instance count overflow");
            std::process::exit(1);
        });
    if nodes.values().any(|n| {
        n.base_address != array_base
            || (n.elem_size != 0 && n.elem_size != struct_size)
            || n.indices[..array_dims]
                .iter()
                .zip(array_bounds)
                .any(|(index, bound)| index >= bound)
    }) {
        eprintln!("Error: inconsistent array geometry or index out of bounds");
        std::process::exit(1);
    }
    for order in &orders {
        let is_current = order == &orders[0];
        let (score, edge_count) = score_candidate(
            &nodes,
            &edges,
            memoryline,
            alpha_cli,
            beta_cli,
            gamma_cli,
            |n| {
                n.base_address
                    + ordered_index(n, array_bounds, order) * struct_size
                    + suffix_offsets[&n.suffix]
            },
        );
        candidates.push(EvaluatedCandidate {
            name: format!("axes:{:?}", order),
            action: if is_current {
                "keep"
            } else {
                "axis_permutation"
            }
            .to_string(),
            dimension: Some(if is_current {
                current_dim
            } else {
                *order.last().unwrap()
            }),
            field: None,
            score,
            edge_count,
            axis_order: order.clone(),
            element_stride: struct_size,
            field_stride: None,
            layout: source.as_ref().map(|(_, fields)| {
                array_layout::construct(
                    array_base,
                    instances,
                    struct_size,
                    fields,
                    &BTreeSet::new(),
                    memoryline,
                )
                .unwrap_or_else(|error| {
                    eprintln!("Error: baseline layout: {error}");
                    std::process::exit(1);
                })
            }),
        });
    }

    if is_struct_array {
        let padded_stride = align_up(struct_size, memoryline);
        for order in &orders {
            let (score, edge_count) = score_candidate(
                &nodes,
                &edges,
                memoryline,
                alpha_cli,
                beta_cli,
                gamma_cli,
                |n| {
                    align_up(n.base_address, memoryline)
                        + ordered_index(n, array_bounds, order) * padded_stride
                        + *suffix_offsets.get(&n.suffix).unwrap_or(&0)
                },
            );
            candidates.push(EvaluatedCandidate {
                name: format!("instance-padding:{:?}", order),
                action: "instance_padding".to_string(),
                dimension: None,
                field: None,
                score,
                edge_count,
                axis_order: order.clone(),
                element_stride: padded_stride,
                field_stride: None,
                layout: source.as_ref().map(|(_, fields)| {
                    array_layout::construct(
                        align_up(array_base, memoryline),
                        instances,
                        padded_stride,
                        fields,
                        &BTreeSet::new(),
                        memoryline,
                    )
                    .unwrap_or_else(|error| {
                        eprintln!("Error: padded layout: {error}");
                        std::process::exit(1);
                    })
                }),
            });
        }

        let (_, fields) = source.as_ref().unwrap();
        if let Err(error) = split_candidates(
            &mut candidates,
            &nodes,
            &edges,
            array_bounds,
            &orders,
            fields,
            array_base,
            struct_size,
            alpha_cli,
            beta_cli,
            gamma_cli,
            memoryline,
        ) {
            eprintln!("Error: split layout search: {error}");
            std::process::exit(1);
        }
    }

    let same_line_conflicts: u64 = edges
        .iter()
        .filter(|e| nodes.contains_key(&e.u) && nodes.contains_key(&e.v))
        .map(|e| e.same_line)
        .sum();
    let cross_line_conflicts: u64 = edges
        .iter()
        .filter(|e| nodes.contains_key(&e.u) && nodes.contains_key(&e.v))
        .map(|e| e.cross_line)
        .sum();
    // A one-dimensional array has no applicable layout candidate: axis
    // permutation is meaningless, instance padding needs a struct stride, and
    // there is no field to split.  When same-line cross-worker writes exist and
    // they dominate the score, "keep" would be a misleading verdict, so report
    // the conflict instead.  Cross-line traffic is not required to be smaller:
    // strided threads normally produce far more of it.
    let conflict_dominates = same_line_conflicts > 0 && !w_sums.is_empty() && w_sums[0] < 0.0;
    let report_conflict_only = array_dims == 1 && !is_struct_array && conflict_dominates;

    if candidates.iter().any(|c| !c.score.is_finite()) {
        eprintln!("Error: nonfinite candidate score");
        std::process::exit(1);
    }
    let current_index = candidates.iter().position(|c| c.action == "keep").unwrap();
    let current_score = candidates[current_index].score;
    let tolerance = 1e-6 * current_score.abs().max(1.0);
    let applicable: Vec<_> = candidates
        .iter()
        .enumerate()
        .filter(|(_, c)| c.edge_count > 0)
        .map(|(i, _)| i)
        .collect();
    let best_index = better_index(&candidates, &applicable, tolerance);
    let selected_index = match best_index {
        Some(i) if candidates[i].score > current_score + tolerance => i,
        _ => current_index,
    };
    let selected = &candidates[selected_index];
    let (action, reason) = if selected.edge_count == 0 {
        (
            "insufficient_evidence",
            "the target subgraph contains no evaluable edges",
        )
    } else if selected_index == current_index {
        (
            "keep",
            "no evaluated candidate improves the current layout beyond tolerance",
        )
    } else {
        (
            selected.action.as_str(),
            "full-graph candidate re-evaluation found an improvement over baseline tolerance",
        )
    };
    let (action, reason) = if report_conflict_only && action == "keep" {
        (
            "conflict_only",
            "same-line cross-worker traffic dominates and no layout candidate applies",
        )
    } else {
        (action, reason)
    };
    let array_base_address = nodes.values().map(|n| n.base_address).min().unwrap_or(0);
    let base_mod_line = if memoryline > 0 {
        array_base_address % memoryline
    } else {
        0
    };
    let stride_mod_line = if memoryline > 0 {
        struct_size % memoryline
    } else {
        0
    };
    let elements_per_line = if stride_mod_line == 0 && struct_size > 0 && struct_size <= memoryline
    {
        memoryline / struct_size
    } else {
        0
    };
    let mut alignment_remedies: Vec<String> = Vec::new();
    if is_struct_array && stride_mod_line != 0 {
        alignment_remedies.push(format!(
            "pad element stride {} -> {} bytes",
            struct_size,
            align_up(struct_size, memoryline)
        ));
    }
    if is_struct_array && base_mod_line != 0 {
        alignment_remedies.push(format!("align array base to {} bytes", memoryline));
    }
    let best_instance_padding = candidates
        .iter()
        .filter(|c| c.action == "instance_padding")
        .map(|c| c.score)
        .fold(None::<f64>, |acc, score| {
            Some(match acc {
                Some(best) if best >= score => best,
                _ => score,
            })
        });
    let margin_over_instance_padding = match best_instance_padding {
        Some(padding) => format!("{:.6}", selected.score - padding),
        None => "null".to_string(),
    };

    let candidate_json = |c: &EvaluatedCandidate| {
        json!({
            "name":c.name,"action":c.action,"dimension":c.dimension.map(|d|format!("dim{d}")),
            "field":c.field,"score":c.score,"edges":c.edge_count,"axis_order":c.axis_order,
            "element_stride":c.element_stride,"field_stride":c.field_stride,
            "physical_layout":c.layout.as_ref().map(Layout::to_json),
        })
    };
    let selected_fields: Vec<_> = selected
        .layout
        .as_ref()
        .map(|l| l.split_fields.iter().map(|f| format!(".{f}")).collect())
        .unwrap_or_default();
    let mut document = json!({
        "schema_version":3,"source":dot_file,"current_dimension":format!("dim{current_dim}"),
        "selected_dimension":selected.dimension.map(|d|format!("dim{d}")),
        "selected_field":selected.field,"selected_fields":selected_fields,
        "action":action,"reason":reason,"current_score":current_score,"selected_score":selected.score,
        "axis_order":selected.axis_order,"element_stride":selected.element_stride,"field_stride":selected.field_stride,
        "parameters":{"k":alpha_cli,"g":beta_cli,"gamma":gamma_cli,"line":memoryline},
        "bounds":array_bounds,"structure":source.as_ref().map(|(name,_)|name),
        "source_fields":source.as_ref().map(|(_,fields)|array_layout::fields_json(fields)),
        "physical_layout":selected.layout.as_ref().map(Layout::to_json),
        "search":{"method":if is_struct_array{"singletons_greedy_addition_and_full_soa"}else{"axis_candidates"},"global_optimum":false,"candidate_count":candidates.len(),
                  "placement_policy":"fixed_base_streams_line_aligned_residual_keeps_slots"},
        "candidates":candidates.iter().map(candidate_json).collect::<Vec<_>>(),
    });
    if is_struct_array {
        document["alignment"] = json!({"array_base":array_base_address,"base_mod_line":base_mod_line,"line_size":memoryline,
            "element_stride":struct_size,"stride_mod_line":stride_mod_line,"elements_per_line":elements_per_line,
            "straddles":base_mod_line!=0||stride_mod_line!=0,"same_line_conflicts":same_line_conflicts,
            "cross_line_conflicts":cross_line_conflicts,"margin_over_instance_padding":margin_over_instance_padding.parse::<f64>().ok(),
            "remedy":if alignment_remedies.is_empty(){"none; every element owns whole cache lines".into()}else{alignment_remedies.join("; ")}});
    }
    let decision_file = dot_file.replace(".dot", ".decision.json");
    let temporary = format!("{decision_file}.tmp-{}", std::process::id());
    let result = serde_json::to_vec_pretty(&document)
        .map_err(|e| e.to_string())
        .and_then(|bytes| {
            std::fs::write(&temporary, bytes)
                .and_then(|_| std::fs::rename(&temporary, &decision_file))
                .map_err(|e| e.to_string())
        });
    if let Err(error) = result {
        let _ = std::fs::remove_file(&temporary);
        eprintln!("Error: writing decision {decision_file}: {error}");
        std::process::exit(1);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn test_regex() {
        let node_re = Regex::new(r#"^\s*"([^"]+)"\s*\[.*?\boffset=(\d+).*\];"#).unwrap();
        let text = "  \"global_2d[0][0]\" [label=\"global_2d[0][0]\", type=\"volatile long[][]\", offset=16];";
        assert!(node_re.is_match(text));

        let name_re = Regex::new(r#"^([^\[]+)((?:\[\d+\])+)(.*)$"#).unwrap();
        let name = "global_2d[0][0]";
        assert!(name_re.is_match(name));
    }

    #[test]
    fn greedy_search_selects_two_streams_and_keeps_competing_writes_in_aos() {
        let fields: Vec<_> = [("a", 0), ("b", 64), ("c", 128), ("cold", 136)]
            .into_iter()
            .map(|(name, offset)| Field {
                name: name.into(),
                offset,
                size: 8,
                type_name: Some("long".into()),
            })
            .collect();
        let mut nodes = HashMap::new();
        for field in fields.iter().filter(|f| f.name != "cold") {
            for index in 0..2 {
                let name = format!("arr[{index}].{}", field.name);
                nodes.insert(
                    name.clone(),
                    ParsedNode {
                        name,
                        base: "arr".into(),
                        indices: vec![index],
                        suffix: format!(".{}", field.name),
                        offset: field.offset,
                        dims: vec![2],
                        elem_size: 192,
                        byte_size: 8,
                        base_address: 0,
                        field: format!(".{}", field.name),
                        field_offset: field.offset,
                        field_size: 8,
                    },
                );
            }
        }
        let edges: Vec<_> = [("a", 0.0, 10.0), ("b", 0.0, 10.0), ("c", 10.0, 0.0)]
            .into_iter()
            .map(|(field, a, b)| Edge {
                u: format!("arr[0].{field}"),
                v: format!("arr[1].{field}"),
                a,
                b,
                same_line: 0,
                cross_line: 0,
            })
            .collect();
        let original = array_layout::construct(0, 2, 192, &fields, &BTreeSet::new(), 64).unwrap();
        let mut baseline =
            mapped_candidate(&nodes, &edges, &[2], &[0], original, 1.0, 15.0, 10.0, 64).unwrap();
        baseline.action = "keep".into();
        assert_eq!(baseline.score, 3.0);
        let mut candidates = vec![baseline];
        split_candidates(
            &mut candidates,
            &nodes,
            &edges,
            &[2],
            &[vec![0]],
            &fields,
            0,
            192,
            1.0,
            15.0,
            10.0,
            64,
        )
        .unwrap();
        let best = better_index(
            &candidates,
            &(0..candidates.len()).collect::<Vec<_>>(),
            1e-6,
        )
        .unwrap();
        let selected = &candidates[best];
        assert_eq!(selected.action, "partial_soa");
        assert_eq!(
            selected.layout.as_ref().unwrap().split_fields,
            BTreeSet::from(["a".into(), "b".into()])
        );
        assert_eq!(selected.score, 21.0);
        let layout = selected.layout.as_ref().unwrap();
        assert_eq!(layout.fields["c"].stride, 192);
        assert_eq!(layout.fields["cold"].offset, 136);
        assert!(
            candidates
                .iter()
                .any(|c| c.action == "full_soa" && c.score == -130.0)
        );
        let mut identities = BTreeSet::new();
        for c in &candidates {
            let layout = c.layout.as_ref().unwrap();
            assert!(identities.insert((layout.split_fields.clone(), c.axis_order.clone())));
        }
    }
}
