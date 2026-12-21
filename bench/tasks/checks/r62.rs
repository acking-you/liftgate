use liftgate_codemode_js::for_each_tool_call;
fn names(s:&str)->Vec<String>{let mut out=Vec::new();for_each_tool_call(s,|v|out.push(v.to_owned()));out}
fn cases(i:usize)->bool{match i{
 0=>names("tools.read.call(null, {}); tools.write.apply(null, [arg])")==["read","write"],
 1=>names("tools['check.run'] . apply (x, []);tools[\"x-y\"].call (a)")==["check.run","x-y"],
 2=>names("tools.fetch?.call(null,q); tools.log.apply?.(null,[])")==["fetch","log"],
 3=>names("tools.a(); `value ${tools.b.call(null,x)}`;tools.c.apply(t,[]);tools.a()")==["a","b","c","a"],
 4=>names("tools.a.apply; tools.b.call; tools.c.calling(); tools.d.bind(t)(); tools[key].call(x); other.foo.apply(x,[])").is_empty(),
 _=>names("/* tools.x.apply() */ 'tools.y.call()';// tools.z()\ntools.a(); tools.a();")==["a","a"]
}}
