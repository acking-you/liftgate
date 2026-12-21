import {takeDueQuotaReads as take,nextQuotaRead as next} from "./src/lib/quota-turns"
const init=()=>({unread:new Map([["a",{first:1000,last:3000}],["b",{first:10,last:50}],["c",{first:20,last:50}],["d",{first:9900,last:12000}]]),lastRead:new Map<string,number>()})
const run=(limit?:number,only?:string)=>[...take(init(),10000,only,limit)].join()
export default [
 ()=>run(1)==="b"&&run(2)==="b,c",
 ()=>{let st=init();take(st,10000,undefined,1);return next(st)===6050&&st.unread.get("a")?.last===3000&&!st.lastRead.has("c")&&st.lastRead.get("b")===10000&&st.unread.size===3},
 ()=>run(0)===""&&run(-1)===""&&run(1.9)==="b",
 ()=>run(1,"a")==="a"&&run(1,"d")===""&&run(0,"c")==="",
 ()=>{let st=init();st.lastRead.set("b",0);return [...take(st,10000,undefined,1)].join()==="c"},
 ()=>run()==="a,b,c"&&run(12)==="b,c,a"
]
