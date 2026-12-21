const t:any=await import("./src/lib/toolcalls"),l:any=await import("./src/lib/live")
import {isDeepStrictEqual as eq} from "node:util"
const rec={task_id:"t",client_tool_calls:["a","b"],native_web_searches:3,native_web_fetches:4,zero_rtt_mcp_ops:1,code_mode_calls:10}
const calls=["ok","error","abandoned","preflight_rejected","pending","abandoned"].map((status,i)=>({task_id:"z",status,route:i%2===0?"provider_hosted":"client_roundtrip",output_spilled:i>=2}))
const thread={turns:["x","  earliest  ","<tool_result> something","<system-reminder>hello</system-reminder>","# AGENTS.md instructions"," "].map(prompt_preview=>({prompt_preview}))}
export default [
 ()=>t.taskToolCount(rec)===10&&t.taskToolCount(rec,15)===15&&t.taskToolCount({...rec,zero_rtt_mcp_ops:undefined})===9&&t.routeGroup("provider_hosted")==="provider",
 ()=>t.routeGroup("client_roundtrip")==="client"&&t.routeGroup("namespace_hub")==="unwrapped"&&t.EMPTY_FILTER.providerOnly===false&&t.isFilterActive({...t.EMPTY_FILTER,providerOnly:true})&&eq(t.filterToolCalls(calls,{...t.EMPTY_FILTER,providerOnly:true,spilledOnly:true}),[calls[2],calls[4]]),
 ()=>eq(t.toolOutcomesByTask(calls).get("z"),{total:6,failed:1,incomplete:2,rejected:1,waiting:1}),
 ()=>[" TOOL_output ok","<tool-result>"," [Tool Result]","function_call_output:ok","tooloutput "].every(l.isToolPreview)&&!["tool outputting","function_calls","a tool result"].some(l.isToolPreview),
 ()=>l.threadTitle(thread)==="earliest"&&thread.turns[0].prompt_preview==="x"&&l.threadTitle({turns:thread.turns.slice(2)})==="",
 ()=>l.threadTitle({turns:[]})===""&&l.threadTitle({turns:[{prompt_preview:"tools"},{prompt_preview:"  tool results from this week?  "}]})==="tool results from this week?"
]
