import * as api from "./src/lib/quota-turns"
const s=()=>({unread:new Map([['x',{first:500,last:91000}],['y',{first:2000,last:4000}],['z',{first:7000,last:9000}]]),lastRead:new Map([['z',3000]])})
const n=api.nextQuotaRead,t=api.takeDueQuotaReads
export default [
()=>n(s())===10000&&[...t(s(),10000)].join()==='y',
()=>n(s(),'x')===60500&&n(s(),'z')===63000&&n(s(),'missing')===null,
()=>{const a=s();const set=t(a,62000,'x');return set.size===1&&set.has('x')&&a.unread.get('x')?.first===62000&&a.unread.get('x')?.last===91000&&a.lastRead.get('x')===62000&&n(a,'x')===122000},
()=>{const a=s();t(a,65000,'z');return a.unread.size===2&&a.lastRead.get('z')===65000&&!a.unread.has('z')&&n(a)===10000},
()=>{const a=s();const ids=t(a,99000);return ids.size===3&&n(a)===null&&a.unread.size===0&&a.lastRead.size===3},
()=>{const a=s();const before=JSON.stringify([...a.unread]);return n(a)===10000&&t(a,9999).size===0&&a.lastRead.size===1&&JSON.stringify([...a.unread])===before}
]
