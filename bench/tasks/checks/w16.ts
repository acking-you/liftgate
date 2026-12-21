import * as a from "./src/lib/assistant/workspace"
async function trial(rev:number|undefined,data:any,fail=false){
 let opens=0,closed=0,aborted=false,puts:any[]=[],ops:any[]=[],ended=false
 const root:any={open(){
  opens++;const req:any={}
  req.result={close(){closed++},transaction(store:string,mode:string){
   ops.push([store,mode]);const tx:any={}
   tx.abort=()=>{aborted=true;queueMicrotask(()=>tx.onabort?.())}
   tx.objectStore=()=>({
    get(key:string){ops.push(key);const get:any={result:rev===undefined?undefined:{revision:rev}}
     queueMicrotask(()=>get.onsuccess());return get},
    put(v:any,k:string){puts.push([v,k]);const op:any={};setTimeout(()=>{op.onsuccess?.();ended=true;if(fail)tx.onerror?.();else tx.oncomplete?.()},3);return op}
   })
   return tx
  }}
  queueMicrotask(()=>req.onsuccess());return req
 }}
 Object.defineProperty(globalThis,"indexedDB",{value:root,configurable:true})
 let result:any,error
 try{result=await Promise.race([a.save("g2",data),new Promise((_,reject)=>setTimeout(()=>reject(Error("late")),180))])}catch(e){error=(e as Error).message}
 return {opens,closed,aborted,ops,puts,ended,result,error}
}
const run=async()=>{
 const data=Object.freeze({...a.empty(),revision:4}),pass=await trial(4,data),fresh=await trial(undefined,a.empty())
 const conflict=await trial(5,data),error=await trial(4,data,true)
 const full=await Promise.all([{topics:Array(41).fill({turns:[]})},{memory:Array(121).fill({})},{topics:[{turns:Array(301)}]},{archives:Array(25)},{model:"水".repeat(4200000)}].map(extra=>trial(4,{...data,...extra})))
 const border=await trial(4,{...data,topics:Array(40).fill({turns:Array(300)}),memory:Array(120),archives:Array(24)})
 return [
 pass.result?.revision===5&&pass.puts[0]?.[0].revision===5&&pass.puts[0]?.[1]==="g2"&&data.revision===4,
 JSON.stringify(pass.ops)==='[["gateways","readwrite"],"g2"]'&&pass.ended&&pass.closed===1,
 conflict.error==="workspace_changed"&&conflict.aborted&&conflict.closed===1&&!conflict.puts.length,
 error.error==="assistant_storage"&&error.closed===1,
 fresh.result?.revision===1&&border.result?.revision===5,
 full.every(t=>t.error==="workspace_full"&&t.opens===0)
 ]
}
const ok=await run().catch(()=>Array(6).fill(false))
export default ok.map(v=>()=>v)
