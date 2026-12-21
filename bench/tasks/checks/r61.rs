use liftgate_harness::args_util::extract_explicit_model_arg as model;
fn parsed(v:&[&str],target:Option<&str>)->bool{model(&v.iter().map(|s|s.to_string()).collect::<Vec<_>>())==target}
fn cases(i:usize)->bool{match i{
 0=>parsed(&["-m","first","--model=second","-mfinal"],Some("final"))&&parsed(&["--model=x","--model","y"],Some("y")),
 1=>parsed(&["-ma/b@c","--","-m","later"],Some("a/b@c"))&&parsed(&["--","-mx"],None),
 2=>parsed(&["--model","-m"," x "],Some("x"))&&parsed(&["-m","--model=ok"],Some("ok")),
 3=>parsed(&["-m=first","-m=","--model","  ","--model"],Some("first"))&&parsed(&["--model","--other"],None),
 4=>parsed(&["--model=-q","-m--bad","-m"," --bad "],None)&&parsed(&["--models=x","hello","-x"],None),
 _=>parsed(&["--model= x/y "],Some("x/y"))&&parsed(&["-m=aa"],Some("aa"))&&parsed(&["-m","z"],Some("z"))&&parsed(&["--model","ok"],Some("ok"))
}}
