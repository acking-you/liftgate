import {chatEvents} from "./src/lib/chat/wire"
import {isDeepStrictEqual as eq} from "node:util"
const act=(query:any,queries?:any,extra={})=>({type:"web_search_call",action:{query,queries,...extra}})
const e=(type:string,item:any)=>chatEvents({event:"message",data:JSON.stringify({type,item})}) as any[]
const done=(output:any[],x="completed")=>chatEvents({event:"response."+x,data:JSON.stringify({response:{output,usage:{input_tokens:4,output_tokens:7},incomplete_details:{reason:"time"}}})})as any[]
const added=(...a:any[])=>e("response.output_item.added",act(a[0],a[1],a[2]))
const src="https://example.org/foo"
const q=(n:number)=>Array.from({length:n},(_,i)=>"a"+i)
export default [
 ()=>eq(added("  你好 ",["two",null,"你好"," ","  three"]),[{kind:"web",sources:[],queries:["你好","two","three"]}]),
 ()=>eq(e("response.output_item.done",act("",[" ab ",false,"ab"],{url:src,sources:[{url:"file:///private"},{url:src}]})),[{kind:"web",sources:[src],queries:["ab"]}]),
 ()=>eq(done([act("a",["b"]),act("c",["b","d"])]),[{kind:"web",sources:[],queries:["a","b","c","d"]},{kind:"usage",usage:{input:4,output:7}},{kind:"done"}]),
 ()=>eq(added("  ",["",4,{},null]),[{kind:"web",sources:[]}])&&eq(added(null,[...Array(16).fill(2),"too late"]),[{kind:"web",sources:[]}])&&eq(added("a0",q(20))[0].queries,q(16)),
 ()=>eq(added("x".repeat(530),["x".repeat(515),"X"])[0].queries,["x".repeat(512),"X"])&&eq(done([act("a0",q(11)),act("a11",q(20))])[0].queries,q(16)),
 ()=>eq(done([act("a")],"incomplete").map(x=>x.kind),["web","usage","incomplete"])&&eq(e("response.output_item.added",{type:"reasoning"}),[])&&eq(e("response.web_search_call.searching",{}),[{kind:"web",sources:[]}])
]
