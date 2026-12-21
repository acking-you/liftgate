import {plannedRuns as run,runningSince as since,historyStart as start} from "./src/components/scheduler/model"
const j=(due:number|null=10,period_secs=2,enabled=true)=>({due,policy:{period_secs,enabled}} as any)
const e=(seq:number,id='a',kind='running')=>({id,seq,kind,at:seq*50} as any)
export default [
()=>run(j(),4010)?.join()==="10,2010,4010"&&run(j(),9)?.length===0,
()=>run(j(0,0),2100)?.join()==="0,1000,2000"&&run(j(10,-2),1010)?.length===2,
()=>run(j(null),100)?.length===0&&run(j(1,60,false),100)?.length===0,
()=>run(j(),4010,3)?.length===3&&run(j(),4011,3)===null&&run(j(),96010)===null&&run(j(),94010)?.length===48,
()=>!start({events:[e(1)]}).truncated&&start({events:[]}).at===0&&start({events:[e(3)]}).at===150&&start({events:[e(4)]}).truncated,
()=>since({events:[e(1),e(2),e(3,"b"),e(4,"a","scheduled")]},'a')===100&&since({events:[]},'x')===null
]
