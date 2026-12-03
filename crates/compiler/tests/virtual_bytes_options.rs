use rinzu_compiler::{
    FileId, IrFunction, OperationKind, SourceFile, Terminator, Type, compile_source,
    directly_constructed_option_return, option_switch_projections, virtual_bytes_options,
    virtual_native_options, virtual_options,
};

fn functions() -> Vec<IrFunction> {
    compile_source(&SourceFile::new(
        FileId(92),
        "virtual-bytes-options.rinzu",
        r#"
import rinzu.list as lists;
import rinzu.map as maps;
import rinzu.bytes as bytes;

fn leaf(data: ByteArray, start: Int, end: Int) -> ByteArray {
    switch bytesSlice(data, start, end) {
        case Option.Some(piece): { return piece; }
        case Option.None: { return byteArray(b"invalid"); }
    }
}
fn escaping(data: ByteArray) -> Option<ByteArray> { return bytesSlice(data, 0, 1); }
fn alias(data: ByteArray) -> ByteArray {
    let candidate = bytesSlice(data, 0, 1);
    switch candidate {
        case Option.Some(piece): { return piece; }
        case Option.None: { return byteArray(b"invalid"); }
    }
}
fn identity(data: ByteArray) -> ByteArray { return data; }
fn calling(data: ByteArray) -> ByteArray {
    switch bytesSlice(data, 0, 1) {
        case Option.Some(piece): { return identity(piece); }
        case Option.None: { return byteArray(b"invalid"); }
    }
}
async fn asynchronous(data: ByteArray) -> ByteArray {
    switch bytesSlice(data, 0, 1) {
        case Option.Some(piece): { return piece; }
        case Option.None: { return byteArray(b"invalid"); }
    }
}
fn scalar(data: ByteArray) -> Int {
    switch bytesGet(data, 0) {
        case Option.Some(value): { return Int(value); }
        case Option.None: { return -1; }
    }
}
fn words(data: List<Int>) -> Int {
    switch lists.get(data, 0) {
        case Option.Some(value): { return value; }
        case Option.None: { return -1; }
    }
}
fn references(data: List<ByteArray>) -> ByteArray {
    switch lists.get(data, 0) {
        case Option.Some(value): { return value; }
        case Option.None: { return byteArray(b"invalid"); }
    }
}
fn scan(data: ByteArray, set: ByteArray, start: Int) -> Int {
    switch bytes.findAny(data, set, start) {
        case Option.Some(index): { return index; }
        case Option.None: { return -1; }
    }
}
fn scan_complement(data: ByteArray, set: ByteArray, start: Int) -> Int {
    switch bytes.findNotAny(data, set, start) {
        case Option.Some(index): { return index; }
        case Option.None: { return -1; }
    }
}
fn map_scalar(data: Map<Int, Int>, key: Int) -> Int {
    switch maps.get(data, key) {
        case Option.Some(value): { return value; }
        case Option.None: { return -1; }
    }
}
fn map_reference(data: Map<Int, ByteArray>, key: Int) -> ByteArray {
    switch maps.get(data, key) {
        case Option.Some(value): { return value; }
        case Option.None: { return byteArray(b"invalid"); }
    }
}
fn escaping_scan(data: ByteArray, set: ByteArray) -> Option<Int> {
    return bytes.findAny(data, set, 0);
}
fn escaping_map(data: Map<Int, Int>, key: Int) -> Option<Int> { return maps.get(data, key); }
fn escaping_words(data: List<Int>) -> Option<Int> { return lists.get(data, 0); }
fn main() {}
"#,
    ))
    .unwrap()
    .ir
    .functions
}

#[test]
fn immediate_indexed_switches_keep_scalar_bits_out_of_reference_roots() {
    for function in functions() {
        let plan = virtual_options(&function);
        match function.name.as_str() {
            "scalar" | "words" | "scan" | "scan_complement" | "map_scalar" => {
                assert!(!plan.values.is_empty());
                assert_eq!(plan.values, plan.scalar_values);
                assert_eq!(plan.scalar_locals.len(), 1);
            }
            "leaf" | "references" | "map_reference" => {
                assert!(!plan.values.is_empty());
                assert!(plan.scalar_values.is_empty());
                assert!(plan.scalar_locals.is_empty());
            }
            _ => assert!(plan.values.is_empty(), "{}", function.name),
        }
    }
}

#[test]
fn only_the_closed_immediate_leaf_switch_has_a_virtual_reference_option() {
    for function in functions() {
        let plan = virtual_bytes_options(&function);
        if function.name == "leaf" {
            assert!(plan.len() >= 2);
            let payload = function
                .blocks
                .iter()
                .flat_map(|b| &b.operations)
                .find(|op| matches!(op.kind, OperationKind::EnumPayload { .. }))
                .unwrap();
            let OperationKind::EnumPayload { operand, .. } = &payload.kind else {
                unreachable!()
            };
            assert!(plan.contains(operand));
            assert_eq!(payload.result.as_ref().unwrap().ty, Type::Bytes);
        } else {
            assert!(plan.is_empty(), "{}: {plan:?}", function.name);
        }
    }
}

#[test]
fn a_wrong_case_or_reassigned_switch_temporary_cannot_use_the_representation() {
    let leaf = functions().into_iter().find(|f| f.name == "leaf").unwrap();
    let mut wrong_case = leaf.clone();
    for op in wrong_case.blocks.iter_mut().flat_map(|b| &mut b.operations) {
        if let OperationKind::EnumPayload { variant, .. } = &mut op.kind {
            *variant = 0;
        }
    }
    assert!(virtual_bytes_options(&wrong_case).is_empty());
    let mut reassigned = leaf;
    for block in &mut reassigned.blocks {
        if let Some(store) = block.operations.iter().find(|op| {
            matches!(&op.kind, OperationKind::StoreLocal { name, .. } if name.starts_with("$switch"))
        }).cloned() {
            block.operations.push(store);
            break;
        }
    }
    assert!(virtual_bytes_options(&reassigned).is_empty());
}

#[test]
fn source_options_use_their_lifetimes_and_not_the_producers_name() {
    use std::collections::HashSet;

    let artifact = compile_source(&SourceFile::new(
        FileId(93),
        "source-options.rinzu",
        r#"
fn produce(value: Int) -> Option<Int> {
    if value == 1 { return Option<Int>.None(); }
    return Option<Int>.Some(value: value);
}
fn call(value: Int) -> Int {
    let saved = produce(value);
    switch saved {
        case Option.Some(item): { return item; }
        case Option.None: { return -1; }
    }
}
fn construct(value: Int) -> Int {
    switch Option<Int>.Some(value: value) {
        case Option.Some(item): { return item; }
        case Option.None: { return -1; }
    }
}
fn escaping(value: Int) -> Option<Int> {
    let saved = produce(value);
    switch saved {
        case Option.Some(item): { return saved; }
        case Option.None: { return saved; }
    }
}
fn cleanup(value: Int) -> Option<Int> {
    try { return Option<Int>.Some(value: value); }
    finally { let finished = value + 1; }
}
fn main() {}
"#,
    ))
    .unwrap();
    let module = &artifact.ir;
    let find = |name| module.functions.iter().find(|f| f.name == name).unwrap();
    let candidates = HashSet::from(["produce".to_owned()]);
    let plan = |name| {
        let function = find(name);
        let projections = option_switch_projections(function, &module.source_types);
        virtual_native_options(function, &module.source_types, &candidates, &projections)
    };
    assert!(directly_constructed_option_return(
        find("produce"),
        &module.source_types
    ));
    assert!(!directly_constructed_option_return(
        find("cleanup"),
        &module.source_types
    ));
    for name in ["call", "construct"] {
        let native = plan(name);
        assert!(!native.values.is_empty(), "{name}");
        assert_eq!(native.values, native.scalar_values);
    }
    assert_eq!(plan("call").scalar_locals.len(), 2);
    assert!(plan("escaping").values.is_empty());
    assert_eq!(
        option_switch_projections(find("escaping"), &module.source_types).len(),
        1
    );

    let mut exceptional = find("call").clone();
    let some = exceptional
        .blocks
        .iter()
        .find_map(|block| match &block.terminator {
            Terminator::Switch { cases, .. } => {
                cases.iter().find(|(tag, _)| *tag == 1).map(|(_, id)| *id)
            }
            _ => None,
        })
        .unwrap();
    let call = exceptional
        .blocks
        .iter_mut()
        .flat_map(|block| &mut block.operations)
        .find(|op| matches!(op.kind, OperationKind::ManagedCall { .. }))
        .unwrap();
    if let OperationKind::ManagedCall { error, .. } = &mut call.kind {
        error.target = some;
    }
    let projections = option_switch_projections(&exceptional, &module.source_types);
    assert!(projections.is_empty());
    assert!(
        virtual_native_options(
            &exceptional,
            &module.source_types,
            &candidates,
            &projections
        )
        .values
        .is_empty()
    );
}
