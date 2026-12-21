const w:any=await import("./src/lib/webtools")
const url="https://www.example.test/ok"
const x={url,title:"title"},f=(a:any)=>w.activityPreview(JSON.stringify(a))
const val=(v:any)=>w.parseWebOutput(JSON.stringify(v)),keep=(list:any)=>val({sources:list}).body.includes("sources")
export default [
 ()=>f({query:"tips"})==="tips"&&f({url,prompt:"read"})==="read · "+url&&val({sources:[x]}).body==="",
 ()=>f({path:"/p",message:"hello"})==="hello"&&f({title:"title",error_code:"oops"})==="oops"&&f({file_path:"/a",filename:"b"})==="/a"&&f({})===""&&w.activityPreview("plain")==="plain",
 ()=>w.hostOf(url)==="example.test"&&w.hostOf("ftp://example.test")===null&&w.hostOf("https://example@example.test/")===null,
 ()=>{const o=val({sources:[{url}, {url:"https://a.test/",title:"a"}]});return o.body===""&&o.sources.length===2&&o.sources[0].url===url},
 ()=>keep([x,x])&&keep([])&&keep([{url:"file:///docs"}])&&keep([null,x]),
 ()=>keep([{...x,snippet:"long excerpt"}])&&keep([{url,extra:true}])&&val({sources:[x],count:1}).body.includes("count")
]
