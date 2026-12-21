import {toolOutcomesByTask as group} from "./src/lib/toolcalls"
import {taskTone} from "./src/components/TaskSheet"
const rec=(status:string,task_id="t")=>({task_id,status} as any)
const state=(status:string,phase="completed")=>taskTone({phase} as any,group([rec(status)]).get("t"))
const a=group([rec("ok"),rec("error"),rec("abandoned"),rec("preflight_rejected"),rec("pending"),rec("ok","z")])
export default [
()=>a.get('t')?.failed===1&&a.get('t')?.rejected===1&&a.get('t')?.incomplete===1,
()=>a.size===2&&a.get('t')?.total===5&&a.get('t')?.waiting===1&&a.get('z')?.total===1,
()=>state("pending")===undefined&&state("ok")===undefined,
()=>["abandoned","preflight_rejected","error"].every(k=>state(k)==="warn"),
()=>state("pending","cancelled")==="warn"&&state("ok","cancelled")==="warn",
()=>state("error","failed")==="err"&&taskTone({phase:"failed"} as any)==='err'
]
