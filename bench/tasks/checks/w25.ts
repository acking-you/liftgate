import * as api from "./src/lib/docblocks"
const s=api.splitDocBlocks,l=api.blockLabel
export default [
()=>{const x=s("before \n<file path=\"src/a.rs\">\nbody\n</file>\nend ") as any;return x.length===3&&x[0].text==='before'&&x[1].kind==='block'&&x[1].body==='body'&&x[1].tag==='file'&&x[2].text==='end'},
()=>{const x=s("   <h.a id=3 msg='a b' active> hi </h.a>")as any;return x.length===1&&x[0].body===' hi '&&JSON.stringify(x[0].attrs)===JSON.stringify([['id','3'],['msg','a b'],['active','']])},
()=>{const x=s("<a>\n<a>b</a>\n</a>\n<b>2</b>")as any;return x.length===2&&x[0].body==="<a>b</a>"&&x[1].body==='2'},
()=>{const x=s('<permissions instructions>\nyes\n</permissions instructions>')as any;return x[0].tag==='permissions'&&x[0].body==='yes'},
()=>s('plain <a>x</a>')===null&&s('<a>no</b>')===null&&s('<b>'+'x'.repeat(4*1024*1024)+'</b>')===null,
()=>l([['id','90'],['name','b'],['path',''],['file','c']])==='c'&&l([['source','s'],['path','p']])==='p'&&l([])===null&&l([['x','y']])===null
]
