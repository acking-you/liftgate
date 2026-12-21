use liftgate_codemode_js::normalize_code_mode_exec_js as norm;
fn cases(i:u8)->bool{
 let (input,expected)=match i{
 0=>(r#"text(String.raw`hello `#[derive(Clone)]`!`);"#,r#"text(String.raw`hello ${"`"}#[derive(Clone)]${"`"}!`);"#),
 1=>(r#"text(String.raw`literal ${}`);"#,r#"text(String.raw`literal ${"$"}{}`);"#),
 2=>(r#"text(String.raw`hello ${a + 2} ${} `key`!`);"#,r#"text(String.raw`hello ${a + 2} ${"$"}{} ${"`"}key${"`"}!`);"#),
 3=>(r#"text(`hello `key`!`);"#,r#"text(`hello \`key\`!`);"#),
 4=>(r#"text(String.raw`合法 \t ${msg}`);"#,r#"text(String.raw`合法 \t ${msg}`);"#),
 _=>(r#"text(String.raw`input \t ${} `中文`!`);"#,r#"text(String.raw`input \t ${"$"}{} ${"`"}中文${"`"}!`);"#)
 };
 let x=norm(input);x==expected&&x==norm(&x)
}
