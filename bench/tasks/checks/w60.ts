import {imageExtension as ext,imageDataUrl as url} from "./src/lib/media"
import {CHAT_IMAGE_ACCEPT as all,isChatImage} from "./src/lib/chat/images"
const accept=(type:string)=>isChatImage({type} as File)
export default [
 ()=>all.toLowerCase().split(",").map(x=>x.trim()).includes("image/avif")&&accept("image/avif")&&url("image/avif","AA==")==="data:image/avif;base64,AA==",
 ()=>url("  IMAGE/AVIF ; codecs=x","abcd\r\nBA==")==="data:image/avif;base64,abcdBA==",
 ()=>ext("Image/AVIF; q=5")==="avif"&&ext("Image/jpeg; foo")==="jpg",
 ()=>accept(" IMAGE/PNG ;type=t")&&accept("IMAGE/AVIF ; q=a"),
 ()=>["image/svg+xml","text/plain; image/png","image/avif-bad","image/avifx;"].every(t=>!accept(t)&&url(t,"AA==")===null),
 ()=>url("image/png","!")==null&&url("image/avif","==="+" ")===null&&accept("image/gif")&&url("image/webp","YQ==")==="data:image/webp;base64,YQ=="
]
