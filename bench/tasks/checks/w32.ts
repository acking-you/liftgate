import {traffic,links} from "./src/components/providers/model"
const r=(id:number,t:number,h:any='cli',p:any='p',finished:any=1)=>({task_id:String(id),provider_id:p,harness_profile:h,started_at_unix_ms:t,finished_at_unix_ms:finished} as any)
const input=[r(8,80),r(7,70,'app'),r(6,60,'cli','p',null),r(5,50),r(4,40,null,'x'),r(3,30,'cli','q')]
const l=()=>links(input)
export default [
()=>traffic([r(1,10),r(2,100,null,'unresolved')],[{...r(3,50),auxiliary_task:true},r(4,20),r(5,15,null,null)]).map(t=>t.task_id).join()==="4,1",
()=>traffic([r(1,5)],[r(1,60)]).length===1&&traffic([r(1,5)],[r(1,60)])[0].started_at_unix_ms===5,
()=>traffic([{...r(3,12),auxiliary_task:true}],[r(3,10)])[0].started_at_unix_ms===10,
()=>l().map(t=>t.client+'-'+t.provider).join()==="cli-p,app-p,-x,cli-q",
()=>l()[0].count===3&&l()[0].live&&!l()[1].live&&l()[0].latest.task_id==="8",
()=>links([r(1,2,'ab','c'),r(2,1,'a','bc')]).length===2&&links([]).length===0
]
