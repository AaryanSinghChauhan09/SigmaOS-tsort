//! tsort — topological sort of directed graphs.
#![forbid(unsafe_code)]

use std::collections::{HashMap, HashSet, VecDeque};

/// Topological sort of edges (pairs "a b" meaning a precedes b).
/// Returns ordered nodes or error if cycle.
pub fn topo_sort(pairs: &[(String, String)]) -> Result<Vec<String>, String> {
    let mut nodes: HashSet<String> = HashSet::new();
    let mut edges: Vec<(String, String)> = Vec::new();
    let mut indeg: HashMap<String, usize> = HashMap::new();
    let mut adj: HashMap<String, Vec<String>> = HashMap::new();
    for (a, b) in pairs {
        nodes.insert(a.clone());
        nodes.insert(b.clone());
        edges.push((a.clone(), b.clone()));
        *indeg.entry(b.clone()).or_insert(0) += 1;
        adj.entry(a.clone()).or_default().push(b.clone());
        indeg.entry(a.clone()).or_insert(0);
    }
    let mut queue: VecDeque<String> = VecDeque::new();
    let mut sorted_nodes: Vec<String> = nodes.iter().cloned().collect();
    sorted_nodes.sort();
    for n in &sorted_nodes {
        if indeg.get(n).copied().unwrap_or(0) == 0 {
            queue.push_back(n.clone());
        }
    }
    let mut out = Vec::new();
    while let Some(n) = queue.pop_front() {
        out.push(n.clone());
        if let Some(succs) = adj.get(&n) {
            for s in succs {
                let d = indeg.get_mut(s).unwrap();
                *d -= 1;
                if *d == 0 {
                    queue.push_back(s.clone());
                }
            }
        }
    }
    if out.len() != nodes.len() {
        return Err("cycle detected".to_string());
    }
    Ok(out)
}
