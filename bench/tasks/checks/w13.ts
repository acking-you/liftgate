import * as api from "./src/lib/chat/store"
const c=(id:string,updatedAt:number,roles:string,dropped=0)=>Object.freeze({id,updatedAt,dropped,messages:[...roles].map((r,i)=>({role:r==='a'?'assistant':'user',i}))})
const old=c("old",3,"uauaua",8),recent=c("recent",9,"ua"),last=c("last",11,"uauaua"),busy=c("busy",1,"uaa")
const data=Object.freeze([old,recent,busy,last])
const take=(count=2,max=3,active=["busy"])=>api.retainConversations(data as any,{maxConversations:count,maxMessages:max},new Set(active))
const ids=(v:any[])=>v.map(r=>r.id).join()
export default [
()=>ids(take().kept)==="last,recent,busy"&&take().evicted.join()==="old",
()=>take().kept[0].messages.map((m:any)=>m.i).join()==="4,5"&&take().kept[0].dropped===4,
()=>take(5).kept.find(t=>t.id==="old")!.dropped===12&&take().trimmedIds.join()==="last,old",
()=>take(1,2).kept[1].messages.length===1&&(take(1,2).kept[1].messages[0] as any).i===2,
()=>take(1,5,["last"]).evicted.join()==="recent,old,busy"&&take(1,5,["last"]).kept.length===1,
()=>take().kept[1]===recent&&ids(data as any)==="old,recent,busy,last"&&last.messages.length===6&&old.dropped===8
]
