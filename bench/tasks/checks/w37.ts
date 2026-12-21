import {traceMarks} from "./src/components/routing/GraphView"
const pick=(...steps:any[])=>traceMarks({steps} as any,{candidate:{cold:'空闲'},skipped:(x:string)=>'-'+x,classLabel:(x:any)=>'!'+x})
const pool={step:'pool',chosen:'a',candidates:[{node:'a',status:'cold'},{node:'b',status:'cold'},{node:'c',status:'eligible'},{node:'d',status:'odd'}]}
const attempt=(node:string,outcome='ok',error?:string)=>({step:'attempt',node,outcome,error})
export default [
()=>pick(pool).b.note==='-空闲'&&pick(pool).b.tone==='neutral'&&pick(pool).d.note==='-odd',
()=>!pick(pool).a&&!pick(pool).c&&Object.keys(pick({step:'pool'})).length===0,
()=>pick(pool,attempt('b')).b.tone==='ok'&&!pick(pool,attempt('b')).b.note,
()=>pick(attempt('b','error','busy'),pool).b.note==='!busy',
()=>pick(attempt('a','error')).a.tone==='err'&&!pick(attempt('a','error')).a.note,
()=>pick(attempt('b','error'),attempt('b')).b.tone==='ok'&&pick(attempt('a'),attempt('a','error')).a.tone==='err'
]
