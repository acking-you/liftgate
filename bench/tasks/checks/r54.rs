use liftgate_types::harness_prompt::json_schema_declares_property as has;
fn cases(i:usize)->bool{
 match i{
  0=>has(r#"{"allOf":[{},{"properties":{"needle":false}}]}"#,"needle"),
  1=>has(r#"{"oneOf":[{},{"anyOf":[{"properties":{"cmd":{"type":"string"}}}]}]}"#,"cmd"),
  2=>!has(r#"{"properties":{"outer":{"properties":{"needle":{}}}}}"#,"needle")&&!has(r#"{"items":{"properties":{"needle":{}}}}"#,"needle"),
  3=>!has(r##"{"$ref":"#/$defs/key","$defs":{"key":{"properties":{"cmd":{}}}}}"##,"cmd"),
  4=>has(r#"{"properties":{"x":{}},"allOf":[null,false,{"oneOf":[{"properties":{"CMD":{}}}]}]}"#,"CMD")&&!has(r#"{"anyOf":{"properties":{"wrong":{}}}}"#,"wrong"),
  _=>!has("invalid","x")&&has(r#"{"properties":{"x":null}}"#,"x")&&!has(r#"{"anyOf":[{"properties":{"X":{}}}]}"#,"x")
 }
}
