import * as api from "./src/lib/media"
const u=api.imageDataUrl,e=api.imageExtension
export default [
()=>['png','jpg','jpeg','webp','gif'].every(t=>u(' Image/'+t.toUpperCase()+' ','YQ==')==='data:image/'+t+';base64,YQ=='),
()=>['image/svg+xml','text/xml','image/png;charset=utf-8',''].every(t=>u(t,'QQ==')===null),
()=>[null,undefined,'','x !','x,','a_b'].every(v=>u('image/png',v)===null),
()=>u('image/jpeg','A+/\r\nA')==='data:image/jpeg;base64,A+/A',
()=>api.decodedBytes(0)===0&&api.decodedBytes(7)===5&&api.decodedBytes(1001)===750,
()=>e(' IMAGE/Jpeg ')==='jpg'&&e('image/J-P.G2')==='jpg2'&&e('invalid')==='img'&&e('image/!!')==='img'
]
