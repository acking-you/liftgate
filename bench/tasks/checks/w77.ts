import {activeMemories} from "./src/lib/assistant/workspace"
const row=(id,text,more={})=>Object.freeze({id,text,tag:"Note",topic:null,enabled:true,pinned:false,updated:10,...more})
const a=row("a"," X   Y ",{pinned:true,updated:33}),b=row("b"," x\ty  ",{topic:"here"}),c=row("c","Z",{updated:25})
const get=(...list)=>activeMemories(Object.freeze({active:"here",memory:Object.freeze(list)}))
const ids=(...list)=>get(...list).map(x=>x.id).join()
export default [
 ()=>ids(a,b)==="b"&&ids(b,a)==="b",
 ()=>ids(row("x","x\nY"),row("y","  "),a)==="a"&&ids(a,row("t","x  yz"))==="a,t",
 ()=>ids(a,{...b,enabled:false},{...b,topic:"gone"},c)==="a,c",
 ()=>ids(row("n","Z",{updated:42}),row("s","z",{updated:6,pinned:true}),c)==="s"&&ids(c,row("n","z",{updated:77}))==="n",
 ()=>ids(c,b,a,row("d","Test",{pinned:true,updated:1}))==="d,c,b",
 ()=>get(a,c)[0].text===a.text&&get(a,b)[0].text===b.text&&get().length===0
]
