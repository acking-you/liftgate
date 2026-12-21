import {RoutingApi} from "./src/lib/routing"
const check=async (i:number)=>{
 let stream:any,stops=0,count=0,send:any
 const stop=()=>{stops++}
 const live:any[]=[]
 const transport=async (...a:any[])=>{send=a;return [{key:1},{key:2}]}
 const api:any=new RoutingApi(transport,(...args:any[])=>{stream=args;return stop})
 const name="team/华 a"
 if(i===1){
  const cancel=api.events((d:any)=>live.push(d),()=>{count++})
  stream[2]("a");stream[3].onResume();cancel()
  return stops===1&&stream[0]==="/api/routing/events"&&stream[1]==="routing"&&live[0]==="a"&&count===1
 }
 if(i===5){
  const a:any=new RoutingApi(transport)
  a.events(()=>{})();a.traceStream("x",()=>{})()
  return !send
 }
 const cancel=api.traceStream(name,(x:any)=>live.push(x))
 if(i===0){
  stream[2]({key:3});cancel()
  return stops===1&&stream[0]==="/api/traces/stream"&&stream[1]==="trace"&&live.length===1&&live[0].length===1&&live[0][0].key===3
 }
 const ac=new AbortController()
 if(i===4){
  await api.traces({route:name,limit:4,session:"x?"},ac.signal)
  const u=new URL(send[0],"https://example.test")
  return u.pathname==="/api/traces"&&u.searchParams.get("limit")==="4"&&u.searchParams.get("session")==="x?"&&u.searchParams.get("route")===name&&send[1].signal===ac.signal
 }
 const p=stream[3].backfill(ac.signal)
 if(i===3)ac.abort()
 await p
 if(i===3)return live.length===0
 const u=new URL(send[0],"https://example.test")
 return u.pathname==="/api/traces"&&u.searchParams.get("limit")==="100"&&u.searchParams.get("route")===name&&send[1].signal===ac.signal&&live.length===1&&live[0].length===2&&live[0][1].key===2
}
const all=await Promise.all(Array.from({length:6},(_,i)=>check(i).catch(()=>false)))
export default all.map(x=>()=>x)
