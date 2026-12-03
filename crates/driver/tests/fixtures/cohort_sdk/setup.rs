pub fn managed_graph_source() -> String {
    let entry = include_str!("managed_graph.rinzu");
    let capture = include_str!("../../../../codegen/tests/fixtures/native-capture-graph.rinzu");
    format!("{entry}\n{capture}")
}
