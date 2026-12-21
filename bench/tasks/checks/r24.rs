use liftgate_v4a::unescape_lenient_json_string as u;
fn cases(i:u8)->bool {
 match i {
  0=>u(r#"A\nB\tC\r\"\\\/"#)=="A\nB\tC\r\"\\/",
  1=>u(r"\u4F60好\u0021\b\f")=="你好!\u{8}\u{c}",
  2=>u(r"\uD83D\uDE80\ud834\udd1e")=="🚀𝄞",
  3=>u(r"A\uD800x\uDFFF") ==r"A\uD800x\uDFFF"&&u(r"\uD900\u0041")==r"\uD900A",
  4=>u(r"\x4F\uXX9Z\n\u123")=="\\x4F\\uXX9Z\n\\u123"&&u("xyz\\")=="xyz\\",
  _=>u(r"\u😊\u0000尾\\n")=="\\u😊\0尾\\n"&&u("原文")=="原文"&&u("")==""
 }
}
