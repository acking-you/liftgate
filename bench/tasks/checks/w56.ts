import {parseWebInput as parse,activityPreview} from "./src/lib/webtools"
function arg(a:unknown,more:object={}){return JSON.stringify({search_query:a,...more})}
const items=[" A ",{q:" B ",query:"C"},{query:"A"},"A",{query:" 狗 "}]
export default [
 ()=>parse(arg(items))?.query==="A · B · 狗"&&activityPreview(arg(items))==="A · B · 狗",
 ()=>parse(arg([true,null,2,{},[],{q:" ",query:"ok"},""]))?.query==="ok",
 ()=>parse(arg(["x","y"],{query:"old"}))?.query==="old"&&parse(arg(items,{queries:["left","right"]}))?.query==="left · right",
 ()=>JSON.stringify(parse(arg(["a","b"],{limit:2}))?.params)==='[["limit","2"]]',
 ()=>parse(arg([]))===null&&parse(arg([{q:null}," "]))===null&&parse(arg([],{url:"https://a.co"}))?.url==="https://a.co",
 ()=>parse(arg("original"))?.query==="original"&&parse(arg([{q:"a"}],{prompt:"why"}))?.prompt==="why"
]
