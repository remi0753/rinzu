use rinzu_compiler::{FileId, SourceFile, compile_source};

#[test]
fn native_layout_records_and_contextual_identifiers_are_valid() {
    compile_source(&SourceFile::new(FileId(1), "native.rinzu", "native {record Input {value:CInt}} fn read(input:Input)->CInt{return input.value;} fn bind(state:Int)->Int{return state;} fn main(){try{let state=bind(1);let input=Input(value:CInt(state));let n=read(input);}catch errors{}}" )).unwrap();
    let text =
        "class Point {const x:Int} fn Point.read(self:Point)->Int{return self.x;} fn main(){}";
    assert!(
        compile_source(&SourceFile::new(FileId(1), "method.rinzu", text))
            .unwrap_err()
            .iter()
            .any(|e| e.message.contains("inside class"))
    );
}
