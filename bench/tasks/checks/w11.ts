import * as api from "./src/lib/liveUpdates"
const go=async()=>{
 const timers=new Map<number,any>();let idx=0
 globalThis.window={setTimeout:(cb,ms)=>{timers.set(++idx,[cb,ms]);return idx},clearTimeout:id=>timers.delete(id)} as any
 const flush=async()=>{for(let j=0;j<6;j++)await Promise.resolve()}
 const jobs:any[]=[];const controller=new AbortController();const {signal}=controller
 const f=api.backfillReader({signal,streaming:true,checkCapacity(){}},s=>new Promise((resolve,reject)=>jobs.push({s,resolve,reject})))
 const cold=jobs.length===0;f();f();f()
 const first=cold&&jobs.length===1&&jobs[0].s===signal
 jobs[0].resolve();await flush()
 const joined=jobs.length===2;jobs[1].resolve();await flush()
 const streaming=timers.size===0&&jobs.length===2
 f();f();controller.abort();jobs[2].resolve();await flush();f()
 const aborted=jobs.length===3
 const other=new AbortController();let n=0
 const g=api.backfillReader({signal:other.signal,streaming:false,checkCapacity(){}},async()=>{if(!n++)throw Error('fixture')})
 g();await flush()
 const recovery=n===1&&timers.size===1&&[...timers.values()][0][1]===3000
 const [key,[cb]]=Array.from(timers.entries())[0];timers.delete(key);cb();await flush()
 other.abort();g();await flush()
 const cleanup=timers.size===0&&n===2
 return [first&&joined,first,streaming,aborted,recovery,cleanup]
}
const ok=await go().catch(()=>Array(6).fill(false))
export default ok.map(v=>()=>v)
