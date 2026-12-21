use liftgate_codex_history::Turn;
use serde_json::json;
fn cases(i:u8)->bool{
 let mut value=json!({"id":"turn","status":"interrupted","items":[{"type":"userMessage","content":[{"type":"text","text":"甲"},{"type":"image"},{"type":"file"},{"type":"text","text":"乙"}]},{"type":"toolCall","text":"ignored"},{"type":"agentMessage","text":"started","phase":"commentary"},{"type":"agentMessage","text":"later","phase":"other"},{"type":"agentMessage","text":"answer","phase":"final_answer"}]});
 let t=Turn::from_wire(&value).unwrap();
 match i{
 0=>t.messages[0].text=="甲\n乙"&&t.messages[0].role=="user",
 1=>t.messages.len()==4&&t.skipped_attachments==2,
 2=>t.messages[1].phase==Some("commentary")&&t.messages[2].phase.is_none()&&t.messages[3].phase==Some("final_answer")&&t.messages[3].role=="assistant",
 3=>t.status=="delivered"&&t.id=="turn",
 4=>{value["completedAt"]=json!(42);Turn::from_wire(&value).unwrap().status=="interrupted"},
 _=>Turn::from_wire(&json!({"id":"x","items":[]})).is_none()&&Turn::from_wire(&json!({"status":"ok","items":[]})).is_none()&&Turn::from_wire(&json!({"id":"t","status":"ok","items":[{"type":"userMessage"}]})).is_none()
 }
}
