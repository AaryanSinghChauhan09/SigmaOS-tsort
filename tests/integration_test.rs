use pretty_assertions::assert_eq;
use sigmaos_tsort::topo_sort;

#[test]
fn sorts_dag() {
    let pairs = vec![
        ("a".to_string(), "b".to_string()),
        ("b".to_string(), "c".to_string()),
    ];
    let out = topo_sort(&pairs).unwrap();
    assert_eq!(out, vec!["a", "b", "c"]);
}

#[test]
fn detects_cycle() {
    let pairs = vec![
        ("a".to_string(), "b".to_string()),
        ("b".to_string(), "a".to_string()),
    ];
    assert!(topo_sort(&pairs).is_err());
}
