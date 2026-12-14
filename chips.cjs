const { chromium, webkit, firefox, expect } = require(process.cwd()+'/node_modules/@playwright/test')
const fs=require('fs'),path=require('path')
;(async()=>{
 for(const engine of [chromium,webkit,firefox]){
  if(!fs.existsSync(engine.executablePath())) { console.log('missing',engine.name());continue }
  const browser=await engine.launch({headless:true,args:engine===chromium?["--mute-audio"]:[]})
  try{
   const p=await browser.newPage({reducedMotion:"reduce",colorScheme:"dark",viewport:{width:1440,height:960}})
   p.setDefaultTimeout(12000)
   const errors=[]
   p.on('pageerror',e=>errors.push(e.message))
   await p.route('**/*',r=>{const u=new URL(r.request().url()),f=path.join("packages/marketing/dist",u.pathname,u.pathname.endsWith('/')?'index.html':'');return u.origin==='https://studio.test'&&fs.existsSync(f)&&fs.statSync(f).isFile()?r.fulfill({path:f}):r.abort()})
   await p.goto('https://studio.test/')
   const list=p.getByRole('list',{name:'Kept skills',exact:true})
   await list.waitFor()
   await p.evaluate(()=>document.fonts.ready)
   const names=await list.getByRole('listitem').allTextContents()
   if (new Set(names).size!==12) throw Error('missing skills')
   console.log(engine.name(),names)
   const gaps=[]
   for(const width of [1440,1121,1120,801,800,561,560,540,511,510,390,366,360,320]){
     await p.setViewportSize({width,height:width>=800?960:width===320?568:844})
     await p.evaluate(()=>new Promise(done=>requestAnimationFrame(()=>requestAnimationFrame(done))))
     const dims=await list.evaluate(l=>{const rc=[...l.children].map(li=>li.getBoundingClientRect());return [innerWidth,Math.round(Math.min(...rc.map(r=>Math.min(r.left,innerWidth-r.right)))),Math.round(document.querySelector('#product').getBoundingClientRect().top-Math.max(...rc.map(r=>r.bottom)))]})
     gaps.push(dims)
     if(engine===chromium&&[1440,390,561,511,320].includes(width)) await p.screenshot({path:path.join(__dirname,'after-'+width+'.png')})
   }
   console.log('width, min edge gap, gap to preview',JSON.stringify(gaps))
   await p.setViewportSize({width:1440,height:960})
   await p.emulateMedia({reducedMotion:'no-preference'})
   await p.reload()
   await p.locator('.pile-scene[data-phase="pile"]').waitFor()
   await p.getByRole('button',{name:'Replay cleanup'}).waitFor()
   await p.getByRole('button',{name:'Replay cleanup'}).click()
   await p.getByRole('button',{name:'Show cleanup result'}).click()
   await p.getByRole('button',{name:'Replay cleanup'}).waitFor()
   await expect(list.getByRole('listitem')).toHaveText(names)
   console.log('cleanup and replay passed',errors)
   if(errors.length||gaps.some(([,x,y])=>x<0 || y<0)) process.exitCode=1
  }finally{await browser.close()}
 }
})().catch(e=>{console.error(e);process.exitCode=1})
