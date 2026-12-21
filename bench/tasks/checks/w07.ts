import {readChatImage} from "./src/lib/chat/images"
import {Buffer} from "node:buffer"
class Reader {
 result:any
 readAsDataURL(blob:Blob){blob.arrayBuffer().then(buf=>{this.result="data:"+blob.type+";base64,"+Buffer.from(buf).toString("base64");this.onload?.()})}
}
class Photo {naturalWidth=10;naturalHeight=20;set src(x){queueMicrotask(()=>this.onload?.())}}
Object.assign(globalThis,{FileReader:Reader,Image:Photo,document:{createElement(){return {getContext(){return {drawImage(){},fillRect(){}}},toDataURL(x){return "data:"+x+";base64,AA=="}}}}})
const test=async (header:string,type:string,want:string,len=30)=>{
 const raw=new Uint8Array(len)
 raw.set(Array.from(header,x=>x.charCodeAt(0)))
 const f=new File([raw],"clip.any",{type})
 const r=await readChatImage(f)
 return r.mediaType===want&&r.dataUrl==="data:"+want+";base64,"+Buffer.from(raw).toString("base64")&&r.name===f.name&&r.width===10&&r.height===20&&r.bytes===len
}
const run=await Promise.all([test("\xff\xd8\xff\xe0","image/png","image/jpeg"),test("\x89PNG\r\n\x1a\n","image/webp","image/png"),test("GIF87a","image/png","image/gif",1800000),test("GIF89a","image/jpeg","image/gif"),test("RIFF1234WEBP","image/png","image/webp"),test("RIFF1234WAVE","image/jpeg","image/jpeg"),test("GIF8","image/png","image/png",4)].map(t=>t.catch(()=>false)))
export default [0,1,2,3,4,5].map(i=>()=>i===5?run[5]&&run[6]:run[i])
