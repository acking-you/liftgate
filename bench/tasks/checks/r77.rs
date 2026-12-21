use liftgate_live_conversations::{LiveConversationStore as S,LiveHistory as H};
fn cases(i:usize)->bool{
 let mut s=S::new();
 s.begin("a",H::default());s.append_output("a","first");s.append_reasoning("a","info");s.finish("a");
 let old=s.conversation("a",true).unwrap();
 match i{
  0=>{s.append_output("a","late");s.append_reasoning("a","late");s.conversation("a",true)==Some(old)},
  1=>!s.replace_history("a",H::default())&&s.conversation("a",true)==Some(old),
  2=>{s.finish("a");s.append_output("a",&"雨".repeat(250000));let a=s.conversation("a",false).unwrap();a.output=="first"&&a.output_dropped_bytes==0&&a.finished},
  3=>{s.begin("a",H::default());let a=s.conversation("a",true).unwrap();a.history_revision==old.history_revision+1&&!a.finished&&a.output.is_empty()&&a.reasoning.is_empty()},
  4=>{s.begin("a",H::default());s.append_output("a","new");s.append_reasoning("a","two");let a=s.conversation("a",true).unwrap();a.output=="new"&&a.reasoning=="two"&&s.replace_history("a",H::default())},
  _=>{s.begin("b",H::default());s.append_output("b","hi");s.append_reasoning("a","ignore");s.conversation("b",true).unwrap().output=="hi"&&s.conversation("a",true)==Some(old)&&!s.replace_history("unknown",H::default())}
 }
}
