import {probeBody} from "./src/lib/probe-sse"
const urls=["data:image/png;base64,Zm8=","data:image/jpeg;base64,YmFy","data:image/webp;base64,QUJD","data:image/gif;base64,RA=="]
const [a,b,c]=["openai_responses","anthropic_messages","openai_chat_completions"]
const send=(protocol,imageUrls=urls)=>probeBody({protocol,model:"demo",prompt:"图片？",imageUrls,providerId:"default"})
const bad=["data:image/svg+xml;base64,QQ==","https://example.invalid/a.png","data:text/plain;base64,QQ==",""]
const one=send(a),two=send(b),rc=one.input[0]?.content,ac=two.messages[0]?.content
const plain=xs=>send(a,xs).input==="图片？"&&send(b,xs).messages[0]?.content==="图片？"
export default [
 ()=>one.input[0]?.role==="user"&&rc?.[0].type==="input_image"&&rc[0].image_url===urls[0]&&ac[0]?.type==="image"&&ac[0].source.type==="base64"&&ac[0].source.media_type==="image/png"&&ac[0].source.data==="Zm8=",
 ()=>rc.length===5&&ac.length===5&&urls.every((u,i)=>rc[i].image_url===u&&ac[i].source.data===u.split(",")[1]&&ac[i].source.media_type===u.slice(5,u.indexOf(";"))),
 ()=>rc.at(-1).type==="input_text"&&ac.at(-1).type==="text"&&[rc,ac].every(q=>q.at(-1).text==="图片？"),
 ()=>plain([])&&plain(bad)&&send(a,[...bad,urls[1]]).input[0].content.length===2&&send(b,[urls[0],...bad]).messages[0].content.length===2,
 ()=>[one,two].every(q=>q.model==="demo"&&q.stream===true)&&two.max_tokens===1024&&two.messages[0].role==="user",
 ()=>send(c).messages[0].content[1].image_url.url===urls[1]&&send(c,bad).messages[0].content[1].image_url.url===bad[1]&&send(c).max_completion_tokens===1024
]
