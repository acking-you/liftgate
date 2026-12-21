import {runDurations,finishedRuns} from "./src/components/scheduler/model"
const e=(id:string,kind:string,at:number,seq:number)=>({id,kind,at,seq})
const events=[e("a","running",10,1),e("b","running",25,2),e("a","scheduled",28,3),e("a","failed",30,4),e("a","ok",40,5),e("b","timeout",50,6),e("","ok",60,7)] as any
const runs=(jobs={})=>finishedRuns({events,jobs} as any)
const row=(t:number)=>({last_at:t,last:'ok',details:{reason:'test'}})
export default [
()=>runDurations(events).get(4)===20&&runDurations(events).get(6)===25,
()=>!runDurations(events).has(5)&&runDurations([e("a","running",0,3),e("a","running",4,5),e("a","ok",15,7)] as any).get(7)===11,
()=>runs().map(x=>x.at).join()==='30,40,50',
()=>runs({a:row(1039)}).length===3&&runs({a:row(1040)}).length===4,
()=>runs({c:row(0)})[0].details?.reason==="test",
()=>runs({b:row(2000),c:row(12)}).map(x=>x.at).join()==='12,30,40,50,2000'
]
