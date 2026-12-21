import {mock} from "bun:test"
mock.module('react',()=>({useEffect:()=>{},useState:(load:any)=>[load(),()=>{}],useCallback:(v:any)=>v}))
const a=await import("./src/hooks/useHashRoute")
function route(hash:string){
 let replacements:any[]=[]
 const win:any={location:{hash},history:{replaceState:(_1:any,_2:any,to:any)=>replacements.push(to)}}
 Object.defineProperty(globalThis,'window',{value:win,configurable:true})
 const res=a.useHashRoute()
 return {...res,replacements,win}
}
export default [
()=>{const x=route("#/agents/de%2Fmo");return x.view==="connect"&&x.arg==="de/mo"&&x.replacements.join()==="#/connect/de%2Fmo"},
()=>route("#/agents").arg==="connect"&&route("#/diagnostics/old").replacements.join()==="#/connect/check"&&route("#/launchers/x").replacements.join()==="#/connect",
()=>{const x=route("#/catalog/key%252B");return x.arg==="key%2B"&&x.view==="catalog"&&x.replacements.length===0},
()=>route("#/live/%GG").arg==="%GG"&&route("#/chat/x/y").arg==="x/y",
()=>{const x=route("#/retired/a");return x.view==="overview"&&x.arg==="a"&&!x.replacements.length&&route("#/chat/").view==="overview"&&route("").arg===null},
()=>{const x=route("#/host");x.navigate("catalog","测 试?");const t=x.win.location.hash==="#/catalog/"+encodeURIComponent("测 试?");x.navigate("live","");return t&&x.win.location.hash==="#/live"}
]
