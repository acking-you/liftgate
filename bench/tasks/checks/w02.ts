const mod:any=await import("./src/lib/probe-sse")
import {isDeepStrictEqual as eq} from "node:util"
const p="openai_chat_completions",a="anthropic_messages",o="openai_responses"
const req={providerId:"sp a/中",model:"xx",protocol:p,passthrough:true,prompt:"go"}
const pre="/p/sp%20a%2F%E4%B8%AD",base=pre+"@passthrough/v1"
const f=(body:any,event="message",p0=p)=>mod.probeEvents(p0,{event,data:typeof body==="string"?body:JSON.stringify(body)})
const ev=(delta:any,finish_reason?:any,id="chatcmpl-1-2")=>f({id,choices:[{delta,finish_reason},{delta:{content:"no"}}]})
const user=(content:any)=>[{role:"user",content}]
export default [
 ()=>eq(ev({role:"assistant",content:"Hi"}),[{kind:"task",taskId:"resp_1-2"},{kind:"text",delta:"Hi"}])&&mod.probePath(req)===base+"/chat/completions",
 ()=>eq(mod.chatCompletionsUrls("https://local",req.providerId,true),{baseUrl:"https://local"+base,endpoint:"https://local"+base+"/chat/completions"})&&mod.probePath({...req,providerId:undefined})==="/v1/chat/completions"&&mod.probePath({...req,protocol:a})===pre+"/v1/messages"&&mod.probePath({...req,protocol:o})===pre+"/v1/responses",
 ()=>eq(mod.probeBody(req),{model:"xx",stream:true,max_completion_tokens:1024,messages:user("go")})&&eq(mod.probeBody({...req,imageUrls:["a","b"]}).messages,user([{type:"image_url",image_url:{url:"a"}},{type:"image_url",image_url:{url:"b"}},{type:"text",text:"go"}])),
 ()=>eq(mod.probeBody({...req,protocol:o}),{model:"xx",stream:true,input:"go"})&&eq(mod.probeBody({...req,protocol:a}),{model:"xx",stream:true,messages:user("go"),max_tokens:1024})&&eq(f({delta:"x"},"response.output_text.delta",o),[{kind:"text",delta:"x"}])&&eq(f({},"message_stop",a),[{kind:"done"}]),
 ()=>eq(ev({content:"Hi"},"length"),[{kind:"text",delta:"Hi"},{kind:"incomplete",reason:"length"}])&&eq(ev({},"content_filter"),[{kind:"incomplete",reason:"content_filter"}])&&eq(ev({role:"assistant"},"stop","other"),[])&&eq(f({usage:{}}),[])&&eq(f("[DONE]"),[{kind:"done"}]),
 ()=>eq(f({error:{message:"bad"}}),[{kind:"error",message:"bad"}])&&eq(f("!"),[])&&eq(mod.splitSseFrames("data: hello\r\n\r\nleft"),{frames:[{event:"message",data:"hello"}],rest:"left"})
]
