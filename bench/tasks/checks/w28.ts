import * as api from "./src/lib/assistant/evidence"
const msgs=[{role:'system',parts:[{kind:'text',text:'omit'}]},{role:'user',parts:[{kind:'text',text:'question'},{kind:'text',text:'hide',is_developer_instructions:true}]},{role:'assistant',parts:[{kind:'text',text:'draft'},{kind:'tool_call',name:'name',arguments:'data'}]},{role:'tool',parts:[{kind:'tool_result',is_error:true,output:'oops'},{kind:'tool_result',output:'done'}]}]
const live=async (extra={})=>api.liveTranscript({liveConversation:async(id:string,history:boolean)=>({messages:history&&id==='t'?msgs:[],finished:true,output:'answer',history_truncated:false,omitted_messages:0,output_dropped_bytes:0,...extra})}as any,{task_id:'t',harness_profile:'codex'}as any)
const capture=async(extra={})=>api.captureTranscript({contextCaptureDetail:async(id:string)=>({record:{},payload:{messages:msgs,assistant_output_preview:'preview',assistant_output:'answer',payload_truncated:false,...extra}})}as any,'cap')
const v=await live(),f=await capture(),g=await capture({assistant_output:null})
const partial=await Promise.all([{finished:false},{omitted_messages:2},{history_truncated:true},{output_dropped_bytes:1}].map(live))
const bad=await capture({assistant_output_truncated:true})
export default [
()=>v.title==='t'&&v.harness==='codex'&&v.partial===false&&v.rows[0].text==='question',
()=>v.rows.map(r=>r.role).join()==='user,assistant,tool,error,tool,assistant'&&v.rows[2].text==='name\ndata'&&v.rows.at(-1)?.text==='answer',
()=>partial.every(x=>x.partial===true),
()=>f.title==='cap'&&f.harness==='Liftgate'&&f.rows.length===6&&f.partial===false,
()=>g.partial===true&&g.rows.at(-1)?.text==='preview',
()=>bad.partial===true&&f.rows.map(x=>x.text).join()===v.rows.map(x=>x.text).join()
]
