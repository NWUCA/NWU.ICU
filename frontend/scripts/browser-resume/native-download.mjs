// Native Chrome download manager, a fresh profile, and a loopback-only fault injector.
// Usage: run.py orchestrates the actual Rust, PostgreSQL and Nginx and supplies the arguments.
import assert from 'node:assert/strict'
import {spawn} from 'node:child_process'
import {createHash} from 'node:crypto'
import {createReadStream, existsSync} from 'node:fs'
import {copyFile, mkdtemp, mkdir, readFile, readdir, rm, writeFile} from 'node:fs/promises'
import http from 'node:http'
import os from 'node:os'
import path from 'node:path'
import {setTimeout as sleep} from 'node:timers/promises'

const [port, expectedSha, sizeText, ttlText, expiryMode, outputZip] = process.argv.slice(2)
const size = Number(sizeText), ttl = Number(ttlText)
assert.ok(['current','legacy'].includes(expiryMode))
const expectedExpiry=expiryMode==='current'?403:429
const expectedCode=expiryMode==='current'?'download_ticket_expired':'captcha_required'
assert.match(port, /^\d{1,5}$/); assert.match(expectedSha, /^[0-9a-f]{64}$/)
const name = 'resume-fixture.bin', firstBytes = 1536 * 1024
const chrome = [process.env.CHROME_BIN,
  path.join(process.env.ProgramFiles || '/', 'Google/Chrome/Application/chrome.exe'),
  '/usr/bin/google-chrome', '/usr/bin/chromium', '/usr/bin/chromium-browser'].find(x => x && existsSync(x))
assert.ok(chrome, 'Install Chromium/Chrome or set CHROME_BIN to its executable')

async function waitFor(label, fn, ms = 18000) {
  const end = Date.now() + ms
  while (Date.now() < end) {
    const value = await fn()
    if (value) return value
    await sleep(100)
  }
  throw new Error(`Timed out waiting for ${label}`)
}

// Send only local CDP commands to a temporary test browser. Do not print signed URLs.
async function tab(debugPort, url) {
  const response = await fetch(`http://127.0.0.1:${debugPort}/json/new?${encodeURIComponent(url)}`, {method:'PUT'})
  const target = await response.json()
  const ws = new WebSocket(target.webSocketDebuggerUrl)
  let next = 0
  const pending = new Map()
  await new Promise((resolve,reject) => {ws.onopen = resolve; ws.onerror = reject})
  ws.onmessage = ({data}) => {
    const message = JSON.parse(data), job = pending.get(message.id)
    if (!job) return
    pending.delete(message.id)
    if (message.error) job.reject(new Error('Chrome DevTools request failed'))
    else job.resolve(message.result)
  }
  const call = (method, params) => new Promise((resolve, reject) => {
    const id = ++next; pending.set(id, {resolve, reject}); ws.send(JSON.stringify({id, method, params}))
  })
  return {close:()=>ws.close(),front:()=>call('Page.bringToFront',{}),
    async click(x,y) {
      await call('Input.dispatchMouseEvent',{type:'mousePressed',button:'left',clickCount:1,x,y})
      await call('Input.dispatchMouseEvent',{type:'mouseReleased',button:'left',clickCount:1,x,y})
    }, async evaluate(expression) {
    const r = await call('Runtime.evaluate', {expression,returnByValue:true,awaitPromise:true,userGesture:true})
    if (r.exceptionDetails) throw new Error('Browser page evaluation failed')
    return r.result.value
  }}
}

const startHtml = `<!doctype html><html lang="en"><meta charset="utf-8"><title>Resume fixture</title>
<button id="download">Download test attachment</button><script>
download.onclick=async()=>{
  const {contents}=await (await fetch('/api/user/csrf/')).json();
  const r=await fetch('/api/resources/file/authorize/',{method:'POST',credentials:'same-origin',
    headers:{'Content-Type':'application/json','X-CSRFToken':contents.csrf_token},
    body:JSON.stringify({path:'/${name}',inline:false})});
  const data=await r.json();
  if(!r.ok || !data.contents?.gate_enabled || data.contents.expires_in!==${ttl}) {
    document.title='Authorization failed: '+r.status+' gate='+Boolean(data.contents?.gate_enabled)+' ttl='+Number(data.contents?.expires_in);return}
  window.location.assign(data.contents.url);
};</script></html>`

// This runs in the test tab. Load the exact Vite build, obtain real metadata,
// and handle each Worker authorization request in the browser's cookie context.
async function packInBrowser(names, expectedSize) {
  const get = async (path, init) => {
    const response = await fetch(path, init)
    if (!response.ok) throw new Error('HTTP ' + response.status)
    return (await response.json()).contents
  }
  const {csrf_token} = await get('/api/user/csrf/')
  const {max_files, max_bytes} = await get('/api/resources/archives/config/')
  const {entries} = await get('/api/resources/browse/?path=%2F')
  const files = names.map(name => entries.find(e => e.path === '/' + name))
  const bytes = expectedSize * names.length
  if (max_files < names.length || max_bytes < bytes || files.some(f => f?.size !== expectedSize)) {
    throw new Error('ZIP fixture metadata mismatch')
  }
  const begin = performance.now()
  const worker = new Worker('/download-worker.js', {type:'module'})
  const grants = []
  try {
    return await new Promise((resolve, reject) => {
      const timeout = setTimeout(() => reject(new Error('Worker timed out')), 60000)
      worker.onerror = () => reject(new Error('Worker failed to start'))
      worker.onmessage = async ({data}) => {
        try {
          if (data.type === 'authorize') {
            if (data.resume || data.index !== grants.length) throw new Error('Unexpected grant sequence')
            const {path} = files[data.index]
            const grant = await get('/api/resources/file/transfer/', {
              method: 'POST', headers:{'Content-Type':'application/json','X-CSRFToken':csrf_token},
              body:JSON.stringify({path}),
            })
            grants.push(data.index)
            worker.postMessage({type:'grant', id:data.id, data:grant})
          } else if (data.type === 'ready') {
            clearTimeout(timeout)
            const elapsed = performance.now() - begin
            const link = document.createElement('a')
            link.href = URL.createObjectURL(data.blob)
            link.download = 'worker-output.zip'
            document.body.appendChild(link)
            link.click()
            link.remove()
            resolve({scenario:'browser_zip', grants:grants.length, source_bytes:bytes, zip_bytes:data.blob.size,
              worker_ms:elapsed, temporary_storage:data.temporary?'opfs':'memory'})
          } else if (data.type !== 'progress') {
            throw new Error('Worker failed')
          }
        } catch (error) { reject(error) }
      }
      worker.postMessage({type:'start', job:{files, zip:true}})
    })
  } finally { worker.terminate() }
}

function faultProxy(s, worker) {
  const server = http.createServer((req,res) => {
    if (req.url === '/') {res.writeHead(200, {'Content-Type':'text/html'}); res.end(startHtml); return}
    if (worker && req.url === '/download-worker.js') {
      res.writeHead(200, {'Content-Type':'text/javascript'}); res.end(worker); return
    }
    if (!req.url.startsWith('/api/')) {res.writeHead(404);res.end();return}
    const file = new URL(req.url,'http://localhost').pathname === '/api/resources/file/'
    // Chrome can automatically retry while offline. Keep these attempts offline until
    // its native downloads page offers a user-initiated Resume button.
    if (file && s.offline) {res.destroy(); return}
    const headers={...req.headers,host:'127.0.0.1',connection:'close'}
    // The real gateway forwards $host without the random test port. Translate only the
    // local harness origin; Rust still verifies the browser CSRF token and cookie.
    if(headers.origin===`http://127.0.0.1:${server.address().port}`) headers.origin='http://127.0.0.1'
    const upstream = http.request({hostname:'127.0.0.1',port,method:req.method,path:req.url, headers}, incoming => {
      res.writeHead(incoming.statusCode, incoming.headers)
      if (!file) {incoming.pipe(res);return}
      const event = {status:incoming.statusCode, urlHash:createHash('sha256').update(req.url).digest('hex'),
        range:req.headers.range, ifRange:req.headers['if-range'],
        contentRange:incoming.headers['content-range'], etag:incoming.headers.etag, modified:incoming.headers['last-modified']}
      s.events.push(event)
      if(incoming.statusCode>=400) {
        // Native downloads may negotiate the HTML representation; check the same API
        // error code in either representation. Never buffer any successful file body.
        const chunks=[];let length=0
        incoming.on('data',chunk=>{length+=chunk.length;if(length<=65536)chunks.push(chunk)})
        incoming.on('end',()=>{
          const body=Buffer.concat(chunks).toString()
          if(incoming.headers['content-type']?.startsWith('application/json')) {
            try {event.expectedCode=JSON.parse(body).errors?.some(e=>e.err_code===expectedCode)===true}
            catch {event.expectedCode=false}
          } else event.expectedCode=body.includes(expectedCode)
        })
      }
      if (!worker && !s.interrupted && incoming.statusCode===200) {
        let remaining=firstBytes
        incoming.on('data', chunk => {
          if (remaining===0) return
          const part=chunk.subarray(0, remaining);res.write(part);remaining-=part.length
          if (!remaining) {
            s.interrupted=true;s.offline=true
            incoming.pause()
            // Give the native downloader time to persist the prefix, then cut the transport.
            setTimeout(()=>{incoming.destroy();res.destroy()},300)
          }
        })
      } else incoming.pipe(res)
    })
    upstream.on('error',()=>{res.destroy()})
    res.on('close',()=>upstream.destroy())
    req.pipe(upstream)
  })
  return server
}

// Traverse Chrome WebUI's open shadow roots. Re-evaluate on every poll because downloads
// are rendered lazily. Use the actual control (not a synthesized HTTP Range request).
const controls = `(() => {
  const walk = root => [...root.querySelectorAll('*')].flatMap(e=>[e,...(e.shadowRoot?walk(e.shadowRoot):[])]);
  const all = walk(document), item = all.find(e=>e.localName==='downloads-item');
  if(!item) return [];
  return walk(item.shadowRoot).filter(e=>['button','cr-button','cr-icon-button'].includes(e.localName)
    && e.getClientRects().length && !e.disabled && !e.hidden && e.getAttribute('aria-hidden')!=='true');
})()`
const resumeSelector = `(b => /^(resume|retry)( download)?$/i.test((b.textContent.trim()||b.title||b.getAttribute('aria-label')||'').trim()))`

async function scenario(expired, worker) {
  const root = await mkdtemp(path.join(os.tmpdir(),'nwuicu-native-resume-'))
  const profile = path.join(root,'profile'), downloads=path.join(root,'downloads')
  const file=path.join(downloads,name), tabs=[], state={events:[],offline:false,interrupted:false}
  const proxy=faultProxy(state, worker)
  let child, exited
  try {
    await mkdir(path.join(profile,'Default'),{recursive:true});await mkdir(downloads)
    await writeFile(path.join(profile,'Default','Preferences'),JSON.stringify({download:{default_directory:downloads,prompt_for_download:false}}))
    await new Promise((resolve,reject)=>{proxy.once('error',reject);proxy.listen(0,'127.0.0.1',resolve)})
    child=spawn(chrome,['--headless=new','--disable-background-networking','--disable-sync','--disable-component-update',
      '--no-first-run','--no-default-browser-check','--lang=en-US','--remote-debugging-port=0',
      '--remote-debugging-address=127.0.0.1',`--user-data-dir=${profile}`,'about:blank'],
      {stdio:'ignore',windowsHide:true})
    exited=new Promise(resolve=>child.once('exit',resolve))
    const debugPort=await waitFor('private Chrome port',async()=>{
      if(child.exitCode!==null)throw new Error('Headless Chrome exited before startup')
      try{return (await readFile(path.join(profile,'DevToolsActivePort'),'utf8')).split('\n')[0]}catch{return null}
    })
    const origin=await tab(debugPort,`http://127.0.0.1:${proxy.address().port}/`);tabs.push(origin)
    if (worker) {
      await waitFor('fixture page',()=>origin.evaluate("Boolean(document.querySelector('#download'))"))
      const info = await origin.evaluate(`(${packInBrowser.toString()})(${JSON.stringify([name,'中文样本.bin'])},${size})`)
      assert.equal(info.grants, 2)
      assert.deepEqual(state.events.map(e => e.status), [200,200])
      assert.notEqual(state.events[0].urlHash, state.events[1].urlHash)
      const archive = path.join(downloads,'worker-output.zip')
      await waitFor('ZIP saved by Chrome',()=>existsSync(archive))
      await copyFile(archive, outputZip)
      console.log(JSON.stringify({...info, worker_sha256:createHash('sha256').update(worker).digest('hex')}))
      return
    }
    const manager=await tab(debugPort,'chrome://downloads/');tabs.push(manager)
    const click = async () => {
      await origin.front()
      const [x,y] = await origin.evaluate("(() => {const r=document.querySelector('#download').getBoundingClientRect();return [r.x+r.width/2,r.y+r.height/2]})()")
      await origin.click(x,y)
    }
    await waitFor('fixture page',()=>origin.evaluate("Boolean(document.querySelector('#download'))"))
    await click()
    await waitFor('initial real attachment GET',async()=>{
      const title=await origin.evaluate('document.title')
      assert.ok(!title.startsWith('Authorization failed'),title)
      return state.interrupted
    })
    const first=state.events[0];assert.equal(first.status,200);assert.ok(first.etag);await manager.front()
    let menuOpened=false
    try {await waitFor('native Resume control',async()=>{
      if(await manager.evaluate(`${controls}.some(${resumeSelector})`))return true
      if(!menuOpened) menuOpened=await manager.evaluate(`(()=>{const b=${controls}.find(x=>x.id==='more-actions');if(!b)return false;b.click();return true})()`)
      return false
    },18000)}
    catch(e) {
      console.error('Native download state:',await manager.evaluate(`(()=>{const x=document.querySelector('downloads-manager').shadowRoot.querySelector('downloads-item')?.data;return x && [x.state,x.percent,x.canResume,x.lastReasonText,x.dangerType]})()`))
      console.error('Visible download controls:',await manager.evaluate(`${controls}.map(x=>[x.id,x.textContent.trim(),x.title])`)); throw e
    }
    if(expired) await sleep((ttl+2)*1000)
    state.offline=false
    assert.equal(await manager.evaluate(`(() => {const b=${controls}.find(${resumeSelector});if(!b)return false;b.click();return true})()`),true)
    const resumed=await waitFor('native resumed request',()=>state.events[1])
    assert.equal(resumed.urlHash,first.urlHash,'Native resume must use the original signed URL')
    assert.match(resumed.range??'',/^bytes=[1-9]\d*-$/,'Chrome must retain the downloaded prefix')
    if(expired) {
      assert.equal(resumed.status,expectedExpiry,'Expired ticket must be refused by the server')
      await waitFor('expired-ticket error representation',()=>resumed.expectedCode!==undefined)
      assert.equal(resumed.expectedCode,true,'Unexpected expired-ticket error code')
      assert.ok(!existsSync(file),'An interrupted download must not be presented as complete')
      // The original task must not be resumed using a different signed URL. The user
      // requests a new download through the normal authorized action and starts over.
      await click()
      await waitFor('freshly authorized GET',()=>state.events.slice(2).some(e=>e.status===200 && !e.range && e.urlHash!==first.urlHash))
    } else {
      assert.equal(resumed.status,206)
      const offset=Number(resumed.range.slice(6,-1))
      assert.ok(offset>0 && offset<=firstBytes)
      assert.equal(resumed.contentRange,`bytes ${offset}-${size-1}/${size}`)
      assert.ok([first.etag,first.modified].includes(resumed.ifRange),'Resume must validate the file version')
    }
    await waitFor('completed browser-managed file',()=>existsSync(file))
    const hash=createHash('sha256')
    for await(const bytes of createReadStream(file))hash.update(bytes)
    assert.equal(hash.digest('hex'),expectedSha,'Downloaded file hash mismatch')
    console.log(JSON.stringify({scenario:expired?'expired_ticket':'valid_ticket',interrupted_after_bytes:firstBytes,
      resumed_status:resumed.status, resume_offset_bytes:Number(resumed.range.slice(6,-1)),
      ...(expired?{expired_error:expectedCode}:{}), fresh_download_after_expiry:expired, sha256_verified:true}))
  } finally {
    tabs.forEach(t=>t.close());proxy.closeAllConnections();proxy.close()
    if(child && child.exitCode===null) {
      child.kill(); await Promise.race([exited,sleep(2000)])
    }
    // The root was created exclusively for this test, never point at an existing profile.
    assert.ok(path.dirname(root)===path.resolve(os.tmpdir()) && path.basename(root).startsWith('nwuicu-native-resume-'))
    await rm(root,{recursive:true,force:true,maxRetries:8,retryDelay:200})
  }
}
if (outputZip) {
  const assets = new URL('../../dist/assets/', import.meta.url)
  const workers = (await readdir(assets)).filter(n => /^resourceDownload\.worker-[\w-]+\.js$/.test(n))
  assert.equal(workers.length,1,'Run pnpm build to prepare the production Worker')
  await scenario(false,await readFile(new URL(workers[0],assets)))
} else {
  await scenario(false)
  await scenario(true)
}
