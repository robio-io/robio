// SPDX-License-Identifier: MPL-2.0
// A disposable TLS identity and fresh Chromium processes. No OS trust changes.
// Chromium pins only the two generated leaf keys. No reusable browser data.
import {browserRows} from "./lab_scenario.mjs"
import assert from "node:assert/strict"
import {spawn,spawnSync,execFileSync} from "node:child_process"
import {createHash,X509Certificate} from "node:crypto"
import {once} from "node:events"
import {connect} from "node:tls"
import {existsSync,mkdtempSync,chmodSync,readFileSync,writeFileSync,renameSync,rmSync} from "node:fs"
import {tmpdir} from "node:os"
import {join,resolve} from "node:path"
import {createInterface} from "node:readline"
import {setTimeout as sleep} from "node:timers/promises"

const cwd=mkdtempSync(join(tmpdir(),"robio web "))
const binary=resolve(process.env.ROBIO||"target/release/robio")
const chrome=process.env.CHROME||(process.platform==="darwin"?"/Applications/Google Chrome.app/Contents/MacOS/Google Chrome":"chromium")
const env={...process.env,ROBIO_HOME:join(cwd,"operator")}
const running=new Set()
const group=process.argv.includes("--domain")?"localhost":"127.0.0.1"
const isolate=process.argv.includes("--isolate")
const custom=process.argv.includes("--integration") ? process.argv[process.argv.indexOf("--integration")+1] : null
assert.notEqual(custom,undefined,"--integration needs a game name")
const cards=custom ? custom==="auction" : process.argv.includes("--cards")
function run(...args){
  const r=spawnSync(binary,[...args,"--json"],{cwd,env,encoding:"utf8",timeout:15000})
  assert.equal(r.status,0,args[0])
  return JSON.parse(r.stdout)
}
const status=()=>run("room","status","state")
function certificates(){
  const read=name=>readFileSync(join(cwd,name))
  const openssl=(...args)=>execFileSync("openssl",args,{cwd,stdio:"ignore"})
  const base="[req]\nprompt=no\ndistinguished_name=dn\nx509_extensions=root\n[dn]\nCN=Robio disposable root\n"
  const ca="basicConstraints=critical,CA:TRUE\nkeyUsage=critical,keyCertSign,cRLSign\nsubjectKeyIdentifier=hash\n"
  const leaf="subjectAltName=DNS:localhost,IP:127.0.0.1\nbasicConstraints=critical,CA:FALSE\nkeyUsage=critical,digitalSignature\nextendedKeyUsage=serverAuth\n"
  writeFileSync(join(cwd,"test.cnf"),base+"[root]\n"+ca+"[leaf]\n"+leaf)
  const key=["-newkey","ec","-pkeyopt","ec_paramgen_curve:P-256","-pkeyopt","ec_param_enc:named_curve","-nodes","-sha256","-config","test.cnf"]
  openssl("req","-x509",...key,"-days","2","-keyout","root.key","-out","root.pem")
  function issue(name,issuer,serial,extension){
    writeFileSync(join(cwd,"test.cnf"),base.replace("Robio disposable root",name)+"[root]\n"+ca+"[leaf]\n"+leaf)
    openssl("req","-new",...key,"-keyout",name+".key","-out",name+".csr")
    openssl("x509","-req","-sha256","-days","1","-in",name+".csr","-CA",issuer+".pem",
      "-CAkey",issuer+".key","-set_serial",String(serial),"-extfile","test.cnf","-extensions",extension,"-out",name+".pem")
  }
  issue("intermediate","root",1,"root")
  const pins=[]
  for(const [i,name] of ["first","second"].entries()){
    issue(name,"intermediate",i+2,"leaf")
    const cert=new X509Certificate(read(name+".pem"))
    const issuer=new X509Certificate(read("intermediate.pem"))
    assert.ok(issuer.ca && cert.issuer===issuer.subject && cert.verify(issuer.publicKey),"invalid generated test chain")
    pins.push(createHash("sha256").update(cert.publicKey.export({format:"der",type:"spki"})).digest("base64"))
  }
  function install(name){
    writeFileSync(join(cwd,"server.key"),read(name+".key"),{mode:0o600})
    chmodSync(join(cwd,"server.key"),0o600)
    writeFileSync(join(cwd,"server.pem"),Buffer.concat([read(name+".pem"),read("intermediate.pem")]))
  }
  async function check(origin,name){
    const socket=connect({host:"127.0.0.1",port:Number(new URL(origin).port),ca:read("root.pem"),
      ...(group==="localhost"?{servername:"localhost"}:{})})
    try{
      await timed(once(socket,"secureConnect"),"verifying test chain")
      assert.ok(socket.authorized)
      assert.ok(socket.getPeerCertificate().raw.equals(new X509Certificate(read(name+".pem")).raw))
    }finally{socket.destroy()}
  }
  return {pin:pins.join(","),install,check}
}
function launch(cmd,args,stdio){
  const proc=spawn(cmd,args,{cwd,stdio,env})
  running.add(proc)
  proc.on("exit",()=>running.delete(proc))
  return proc
}
async function timed(action,what,ms=15000){
  let timer
  try{
    return await Promise.race([action,new Promise((_,reject)=>{timer=setTimeout(()=>reject(Error(what)),ms)})])
  }finally{clearTimeout(timer)}
}
async function host(){
  const proc=launch(binary,["host","arena","--port","0","--state","state","--drop-in",
    "--cert","server.pem","--key","server.key",...(group==="localhost"?["--domain",group]:[]),
    "--teams","2","--stop-on-eof","--invite-ttl-secs","18","--json",
    ...(cards?[]:["--rtt-ms","120","--jitter-ms","20","--loss-pct","5","--reorder-pct","10"])],["pipe","pipe","ignore"])
  const it=createInterface({input:proc.stdout})[Symbol.asyncIterator]()
  const ready=JSON.parse((await timed(it.next(),"host readiness")).value)
  assert.equal(ready.event,"ready",ready.message)
  assert.ok(ready.dropIn && ready.browserGroup && !ready.developmentCertificate)
  assert.equal(ready.workerIsolation,isolate)
  const invitation=run(...ready.inviteNext.slice(1,-1))
  assert.ok(invitation.client.startsWith("https://"+group+":") && invitation.client.includes("/#drop-in="))
  for(const item of ["joinCode","roomKey","adminKey","adminSocket","next"])assert.ok(!(item in invitation))
  assert.ok(!JSON.stringify(ready).includes(invitation.client.split("#")[1]))
  const raw=execFileSync(binary,["invite","state","--drop-in"],{cwd,env,timeout:8000}).toString().trim()
  assert.ok(raw===invitation.client)
  async function stop(){
    const exited=once(proc,"exit")
    proc.stdin.end()
    const done=JSON.parse((await timed(it.next(),"clean host stop")).value)
    assert.equal((await timed(exited,"exit"))[0],0)
    return done
  }
  return {ready,url:raw,stop}
}
function browser(index,pin,lanAddress){
  const proc=launch(chrome,["--headless","--user-data-dir="+join(cwd,"browser"+index),
    "--disable-background-networking","--disable-extensions","--no-first-run","--disable-sync",
    "--no-proxy-server","--host-resolver-rules=MAP localhost 127.0.0.1, MAP * ~NOTFOUND, EXCLUDE 127.0.0.1"+(lanAddress?", EXCLUDE "+lanAddress:""),
    ...(pin?["--ignore-certificate-errors-spki-list="+pin]:[]),"--remote-debugging-pipe","about:blank"],
    ["ignore","ignore","ignore","pipe","pipe"])
  let buffer="",id=0
  const calls=new Map()
  let stopped
  function disconnected(reason){
    stopped ||= Error("Chrome profile "+index+": "+reason)
    for(const pending of calls.values())pending.reject(stopped)
    calls.clear()
  }
  proc.once("exit",(code,signal)=>disconnected("exited ("+(signal??code)+")"))
  proc.stdio[3].on("error",e=>disconnected("write pipe "+e.code))
  proc.stdio[4].on("error",e=>disconnected("read pipe "+e.code))
  proc.stdio[4].once("end",()=>disconnected("debugging pipe closed"))
  proc.stdio[4].setEncoding("utf8").on("data",chunk=>{
    const parts=(buffer+chunk).split("\0")
    buffer=parts.pop()
    for(const part of parts){
      const value=JSON.parse(part)
      if(value.id){
        const pending=calls.get(value.id)
        if(pending){
          if(value.error)pending.reject(Error(pending.method+" failed ("+value.error.code+")"))
          else pending.resolve(value.result)
        }
        calls.delete(value.id)
      }
    }
  })
  function send(method,params={},sessionId){
    if(stopped)return Promise.reject(stopped)
    const request=++id
    return timed(new Promise((resolve,reject)=>{
      calls.set(request,{method,resolve,reject})
      proc.stdio[3].write(JSON.stringify({id:request,method,params,sessionId})+"\0")
    }),"Chrome profile "+index+" timed out during "+method).finally(()=>calls.delete(request))
  }
  // The debugging pipe can accept commands before Chrome has its first
  // window. Keep that blank tab alive when a test closes all player tabs.
  let started
  async function waitForWindow(){
    const deadline=Date.now()+15000
    do {
      const {targetInfos}=await send("Target.getTargets")
      if(targetInfos.some(t=>t.type==="page" && t.url==="about:blank"))return
      await sleep(50)
    }while(Date.now()<deadline)
    throw Error("Chrome profile "+index+" did not open its initial window")
  }
  async function open(url,interrupt=false,touch=false){
    started??=waitForWindow()
    await started
    const {targetId}=await send("Target.createTarget",{url:"about:blank"})
    const {sessionId}=await send("Target.attachToTarget",{targetId,flatten:true})
    const call=(method,args)=>send(method,args,sessionId)
    const evaluate=async expression=>{
      const r=await call("Runtime.evaluate",{expression,returnByValue:true})
      return r.exceptionDetails?undefined:r.result.value
    }
    const wait=async(expr,what,timeout=15000)=>{
      const end=Date.now()+timeout
      while(Date.now()<end){
        if(await evaluate(expr))return
        await sleep(70)
      }
      const label=await evaluate('document.querySelector("#status")?.textContent')
      const diagnostic=await evaluate('[document.title,document.readyState,typeof ready,typeof openGroup,document.visibilityState,typeof roster==="object" && roster ? [roster.phase,roster.online,mode,roster.mask,roster.roles[0],roster.roles[1],confirmed,locked,choice,vote]:""].join(" ")')
      throw Error(what+" ("+(label||"page unavailable")+", "+diagnostic+")")
    }
    const text=prefix=>wait('document.querySelector("#status")?.textContent.startsWith('+JSON.stringify(prefix)+')',prefix)
    const online=async i=>{
      await wait("ready && seat==="+i,"waiting for player "+i)
      assert.ok(await evaluate('location.hash==="" && !history.state.ticket && !history.state.attempt && !history.state.room && isSecureContext'))
    }
    const close=()=>send("Target.closeTarget",{targetId})
    const reload=()=>call("Page.reload",{ignoreCache:true})
    await call("Page.enable")
    if(touch){
      await call("Emulation.setDeviceMetricsOverride",{width:412,height:915,deviceScaleFactor:1,mobile:true})
      await call("Emulation.setTouchEmulationEnabled",{enabled:true,maxTouchPoints:5})
    }
    if(interrupt)await call("Page.addScriptToEvaluateOnNewDocument",{source:`
      // Drop just the first assignment and first Welcome, then reload.
      // The client has to use its committed proof and exact join attempt.
      window.WebSocket=class GuestSocket extends WebSocket {
        constructor(...args){
          super(...args)
          this.addEventListener("message",event=>{
            const packet=new Uint8Array(event.data)
            const marker=packet[0]===15 && packet[1]===1 ? "placement":packet[0]===2?"welcome":null
            if(marker && !sessionStorage.getItem(marker)){
              sessionStorage.setItem(marker,"lost")
              event.stopImmediatePropagation()
              this.close()
              location.reload()
            }
          })
        }
      }`})
    const navigation=await call("Page.navigate",{url})
    assert.ok(!navigation.errorText,navigation.errorText)
    return {call,evaluate,wait,text,online,close,reload}
  }
  return {open,async close(){
    const end=once(proc,"exit")
    await send("Browser.close")
    await timed(end,"browser exit")
  }}
}
async function catalogPlay(){
  const all=process.argv.includes("--all")
  const selected=run("lab","--list").games.filter(g=>all||["trump","triangle","claim","dash"].includes(g.id))
  assert.equal(selected.length,all?100:4)
  const profile=browser(0)
  const stats={games:0,workerIsolation:isolate,seats:0,restored:0,clicks:0,views:0,terminals:0}
  for(const game of selected){
    const live=game.mode==="live"
    const start=launch(binary,["start",game.id,"--example",game.id,"--json",...(isolate?["--isolate"]:[]),
      ...(live?["--rtt-ms","120","--jitter-ms","20","--loss-pct","5","--reorder-pct","10"]:[])],["ignore","pipe","ignore"])
    const it=createInterface({input:start.stdout})[Symbol.asyncIterator]()
    const ready=JSON.parse((await timed(it.next(),"dev readiness")).value)
    assert.equal(ready.event,"ready",game.id)
    assert.equal(ready.devSeatRecovery,true)
    assert.equal(ready.workerIsolation,isolate)
    const rows=browserRows(game,JSON.parse(readFileSync(resolve(cwd,ready.directory,"scenario.json"))))
    const tabs=[]
    async function openPlayers(){
      for(let i=0;i<game.seats;i++){
        const tab=await profile.open(ready.client)
        await tab.wait("ready && seat==="+i,game.id+" player "+i)
        assert.ok(await tab.evaluate("globalThis.fieldsAtJoin=Array.from(document.querySelectorAll('section strong'));fieldsAtJoin.length>0"))
        tabs.push(tab)
      }
    }
    async function closePlayers(){
      await Promise.all(tabs.splice(0).map(tab=>tab.close()))
    }
    async function check(row){
      await Promise.all(tabs.map(async(tab,i)=>{
        const view=row.expect[i], [winner,turn,lo,hi,locked]=view
        const stage=lo+hi*256, label=game.id+" stage "+stage+" seat "+i
        const disabled=!!(winner || (locked && !live) || (turn && turn!==i+1))
        await tab.wait("ready && sequence===confirmed && current>="+stage+" && state[4]==="+locked,label)
        const actual=await tab.evaluate(`({
          view:Array.from(state),board:Array.from(document.querySelectorAll("section strong"),e=>Number(e.textContent)),
          reused:Array.from(document.querySelectorAll("section strong")).every((e,i)=>fieldsAtJoin[i]===e),
          correctButtons:buttons.every(b=>b.disabled===${disabled}),count:buttons.length,
          phase:document.querySelector("#phase").textContent
        })`)
        assert.deepEqual(actual.view,view,label)
        assert.deepEqual(actual.board,view.slice(5),label)
        assert.equal(actual.count,game.choices,label)
        assert.ok(actual.reused,label)
        assert.ok(actual.correctButtons,label)
        stats.views++
        if(winner){
          assert.equal(actual.phase,winner===255?"Draw":winner===254?"Shared victory":"Player "+winner+" wins",label)
          stats.terminals++
        }
      }))
    }
    await openPlayers()
    stats.seats+=tabs.length
    for(const [index,row] of rows.entries()){
      for(const [i,move] of row.inputs.entries()){
        if(!move.length)continue
        const delta=await tabs[i].evaluate(`(()=>{
          const before=sequence
          buttons[${move[0]-1}].click()
          return sequence-before
        })()`)
        if(delta===0){
          assert.equal(game.mode,"sealed")
          assert.equal(await tabs[i].evaluate("state[4]"),1)
        }else{
          assert.equal(delta,1)
          stats.clicks++
        }
      }
      await check(row)
      // Live rounds advance on a clock after all seats have acted. Recover
      // before that clock starts. In sealed games restore a locked choice.
      if(index===(live || rows.length===2 ? 0 : 1)){
        await closePlayers()
        await openPlayers()
        await check(row)
        stats.restored+=tabs.length
      }
    }
    await closePlayers()
    const exit=once(start,"exit")
    start.kill("SIGINT")
    assert.equal((await timed(exit,"stop dev"))[0],0)
    stats.games++
    if(stats.games%10===0)console.error("Verified "+stats.games+" browser games")
  }
  await profile.close()
  assert.equal(stats.seats,stats.restored)
  assert.equal(stats.seats,stats.terminals)
  console.log(JSON.stringify(stats))
}

async function royalePlay(){
  const proc=launch(binary,["host","arena","--example","royale","--play","--state","state","--json",
    "--port","0","--stop-on-eof","--idle-timeout-secs","4","--rtt-ms","150","--jitter-ms","35",
    "--loss-pct","100","--reorder-pct","10",...(isolate?["--isolate"]:[])],["pipe","pipe","ignore"])
  const it=createInterface({input:proc.stdout})[Symbol.asyncIterator]()
  const host=JSON.parse((await timed(it.next(),"royale readiness")).value)
  assert.equal(host.event,"ready",host.message)
  assert.equal(host.workerIsolation,isolate)
  assert.equal(host.idleSnapshots.everyTicks,30)
  const profile=browser(0)
  const tab=await profile.open(host.client)
  await tab.wait("ready && seat===0 && local.player.hp>0 && confirmed>0","first acknowledged move")
  await tab.evaluate("globalThis.original=socket;true")
  await tab.wait("ready && !local.player.hp && !result && confirmed===sequence","elimination")
  assert.ok(await tab.evaluate("!seen.size && state.length===19 && remote.samples.every(s=>s.pose.size===0)"))
  const dead=status()
  assert.equal(dead.connected,1)
  const before=dead.seats[0]
  await tab.wait('matchFinished && result && document.querySelector("#goal").textContent==="Round complete"',"round result",30000)
  assert.ok(await tab.evaluate("socket===original && !seen.size && state.length===19 && !local.pending.length"))
  const outcome=await tab.evaluate("result")
  const frozen=status()
  assert.ok(frozen.matchFinished && frozen.tick>0 && frozen.journalUsage.bytes>0)
  assert.equal(frozen.workerUsage,null)
  assert.equal(frozen.workerGroupUsage,null)
  assert.ok(await tab.evaluate("send([0,0,0])===undefined"))
  // Stay quiet beyond the browser deadline and two host ping windows.
  await sleep(9000)
  const quiet=status()
  const after=quiet.seats[0]
  assert.ok(quiet.matchFinished)
  assert.equal(quiet.tick,frozen.tick)
  assert.equal(quiet.totalTicks,frozen.totalTicks)
  assert.equal(quiet.journalUsage.bytes,frozen.journalUsage.bytes)
  assert.equal(after.snapshotBytes,frozen.seats[0].snapshotBytes)
  assert.equal(after.idleSnapshotsSkipped,frozen.seats[0].idleSnapshotsSkipped)
  assert.equal(after.inputBytes,before.inputBytes)
  assert.equal(after.ack,before.ack)
  assert.equal(after.idleTimeouts,0)
  assert.ok(after.idleSnapshotsSkipped>before.idleSnapshotsSkipped)
  assert.ok(after.connected && await tab.evaluate("ready && socket===original"))
  // Reconnect during the inactive period. A fresh Full must precede deltas.
  await tab.reload()
  await tab.wait("!globalThis.original && ready && matchFinished && !local.player.hp && state.length===19 && result==="+outcome,"result on resume")
  assert.equal(status().tick,frozen.tick)
  await tab.evaluate("globalThis.resumed=socket;true")
  assert.ok(run(...status().rematchNext.slice(1,-1)).started)
  await tab.wait("ready && !result && local.player.hp>0 && seen.size>0 && confirmed>0","active after rematch")
  assert.ok(await tab.evaluate("socket===resumed && seat===0"))
  await profile.close()
  const exit=once(proc,"exit")
  proc.stdin.end()
  const stopped=JSON.parse((await timed(it.next(),"royale shutdown")).value)
  assert.equal((await timed(exit,"exit"))[0],0)
  const replay=run("replay","state/match.rbj","--project","arena")
  assert.equal(replay.matchNumber,2)
  assert.equal(replay.journalHash,stopped.journalHash)
  console.log(JSON.stringify({royale:true,workerIsolation:isolate,lossPct:100,eliminated:true,
    outcome,frozenTick:frozen.tick,quietMs:9000,quietSnapshotBytes:after.snapshotBytes-frozen.seats[0].snapshotBytes,skipped:after.idleSnapshotsSkipped-before.idleSnapshotsSkipped,
    postEliminationInputBytes:after.inputBytes-before.inputBytes,
    inactiveSnapshotBytes:after.snapshotBytes-before.snapshotBytes,
    idleTimeouts:after.idleTimeouts,resumed:true,rematch:true,replayVerified:true}))
}

async function browserLan(){
  run("new","arena","--players","2")
  const real=process.argv.includes("--private-interface")
  const job=launch(binary,["play","arena","--lan",...(real?[]:["--bind","127.0.0.1"]),"--json"],["ignore","pipe","ignore"])
  const room=JSON.parse((await timed(once(createInterface({input:job.stdout}),"line"),"LAN ready"))[0])
  assert.equal(room.event,"ready",room.message)
  const url=room.lanClient
  assert.ok(url.startsWith("http://"+room.lanAddress+"/#lan="))
  assert.equal(room.lanEncrypted,false)
  assert.ok(url===run("invite",room.stateDirectory,"--drop-in").client)
  assert.ok(!url.includes(room.client.split("#")[1]))
  const status=()=>run("room","status",room.stateDirectory)
  const a=browser(0), b=browser(1,null,new URL(url).hostname)
  const host=await a.open(room.client)
  await host.wait("ready && seat===0","host reserved")
  await host.evaluate("document.querySelector('#robio-invite').click()")
  await host.wait("document.querySelector('#robio-sharing').open","QR dialog")
  assert.ok(await host.evaluate("document.querySelector('#robio-sharing input').value")===url)
  assert.ok(await host.evaluate("document.querySelector('#robio-sharing canvas').width>190"))
  await host.evaluate("document.querySelector('#robio-sharing').close()")
  const incomplete=await b.open(url.split("#")[0])
  await incomplete.wait('document.querySelector("h1")?.textContent==="Check your invitation"',"missing fragment")
  await incomplete.close()
  // A stale or mistyped secret cannot consume a seat. Closing the socket
  // before assignment exercises the same UI as a blocked WebSocket.
  const bad=await b.open(url.replace(/#lan=(.)/,(_,x)=>"#lan="+(x==="0"?"1":"0")))
  await bad.wait('document.querySelector("h1")?.textContent==="Cannot join this room" && !document.querySelector("button").hidden',"failed reservation")
  await bad.close()
  run("room","pause-drop-in",room.stateDirectory)
  const paused=await b.open(url)
  await paused.wait('document.querySelector("h1")?.textContent==="New players paused"',"paused")
  await paused.close()
  assert.equal(status().matchRequests,0)
  run("room","resume-drop-in",room.stateDirectory)
  const guest=await b.open(url,true,true)
  await guest.wait("ready && seat===1","checked touch guest after lost assignment and welcome")
  assert.ok(await guest.evaluate('location.hash==="" && location.pathname==="/game" && !localStorage.length'))
  if(real)assert.ok(await guest.evaluate("!isSecureContext && !crypto.subtle"))
  assert.equal(status().matchRequests,1)
  const full=await b.open(url)
  await full.wait('document.querySelector("h1")?.textContent==="Room full"',"full room")
  await full.close()
  await guest.call("Page.bringToFront")
  const fire=await guest.evaluate('document.getElementById("trigger").getBoundingClientRect().toJSON()')
  await guest.call("Input.dispatchTouchEvent",{type:"touchStart",touchPoints:[{x:fire.x+fire.width/2,y:fire.y+fire.height/2}]})
  await guest.wait("ready && local.confirmed.cd>0","touch fire")
  await guest.call("Input.dispatchTouchEvent",{type:"touchEnd",touchPoints:[]})
  await host.wait("local.confirmed.hp<100","authoritative hit on host")
  const ack=status().seats[1].ack
  await guest.reload()
  await guest.wait("ready && seat===1 && confirmed>"+ack,"guest reloaded")
  const resumed=status()
  assert.ok(resumed.seats[1].resumes>=1 && resumed.seats[1].recoveredWelcomes>=1)
  assert.equal(resumed.matchRequests,1)
  await Promise.all([a.close(),b.close()])
  const exited=once(job,"exit")
  job.kill("SIGINT")
  await timed(exited,"LAN stop")
  assert.ok(!existsSync(room.stateDirectory))
  console.log("Direct LAN browser, QR, guest limits, recovery, touch controls and cleanup passed")
}
async function newGamePlay(){
  const generated=run("new","arena","--template","fps","--players","12")
  assert.equal(generated.seats,12)
  run("resize","arena","--players","8")
  const bind=process.argv.includes("--private-interface")?[]:["--bind","127.0.0.1"]
  const proc=launch(binary,["play","arena","--lan","--pinned",...bind,"--json"],["ignore","pipe","ignore"])
  async function ready(job){
    const line=await timed(once(createInterface({input:job.stdout}),"line"),"waiting for room")
    const info=JSON.parse(line[0])
    assert.equal(info.event,"ready",info.message)
    return info
  }
  const room=await ready(proc)
  assert.ok(room.dropIn && room.developmentCertificate && room.client)
  assert.equal(room.seats,8)
  assert.equal(room.teams,2)
  const invitation=run("invite",room.stateDirectory,"--drop-in")
  assert.ok(invitation.joinCode)
  const guest=spawn(binary,["join","--json"],{cwd,env:{...env,ROBIO_HOME:join(cwd,"guest")},stdio:["pipe","pipe","ignore"]})
  running.add(guest)
  guest.on("exit",()=>running.delete(guest))
  guest.stdin.end(invitation.joinCode+"\n")
  const player=await ready(guest)
  assert.equal(player.seat,1)
  const profiles=[browser(0),browser(1)]
  const [host,friend]=await Promise.all([profiles[0].open(room.client),profiles[1].open(player.client)])
  for(const [i,page] of [host,friend].entries()){
    await page.wait('ready && seat==='+i+' && element("mode").textContent.startsWith("4 vs 4")',"resized FPS")
    assert.ok(await page.evaluate('element("personal").textContent.includes("'+(i?"Ember":"Ion")+'")'))
  }
  const sequence=await friend.evaluate('keys.add("KeyW");keys.add("Space");sequence')
  await friend.wait("confirmed>"+(sequence+2),"guest actions acknowledged")
  await friend.reload()
  await friend.wait("ready && seat===1 && confirmed>0","guest recovered after reload")
  await host.wait("ready && seat===0","host retained the first seat")
  await Promise.all(profiles.map(p=>p.close()))
  for(const job of [guest,proc]){
    const closed=once(job,"exit")
    job.kill("SIGINT")
    await timed(closed,"closing the temporary room")
  }
  assert.ok(!existsSync(room.stateDirectory))
  console.log("New FPS, resize, private invitation, browser input, seat recovery and cleanup passed")
}

async function devPlay(){
  const fps=process.argv.includes("--fps")
  run("init","arena","--example",fps?"heroes":"cards",...(isolate?["--isolate"]:[]))
  const proc=launch(binary,["start","arena","--json",...(fps?
    ["--rtt-ms","120","--jitter-ms","20","--loss-pct","5","--reorder-pct","10"]:[])],["ignore","pipe","ignore"])
  const it=createInterface({input:proc.stdout})[Symbol.asyncIterator]()
  const ready=JSON.parse((await timed(it.next(),"dev readiness")).value)
  assert.equal(ready.event,"ready")
  assert.equal(ready.workerIsolation,isolate)
  const url=ready.client
  assert.equal(ready.devSeatRecovery,true)
  assert.ok(url.endsWith(":dev"+(fps?12:2)))
  const profile=browser(0)
  const first=await profile.open(url)
  await first.wait("ready && seat===0","first dev tab")
  const other=await profile.open(url,true)
  await other.wait("ready && seat===1 && sessionStorage.welcome==='lost'","lost Welcome and reload")
  const encrypted=tab=>tab.evaluate(`localStorage.length===2 && !history.state.ticket && !history.state.attempt &&
    Object.keys(localStorage).every(k=>k.startsWith("robio.dev.v1.")&&!k.includes(room)) &&
    Object.values(localStorage).every(v=>/^[0-9a-f]{92}$/.test(v)&&!v.includes(room)&&!v.includes(
      ticket.slice(1).map(x=>x.toString(16).padStart(2,"0")).join("")))`)
  assert.ok(await encrypted(first) && await encrypted(other))
  if(fps){
    for(const [index,tab] of [first,other].entries()){
      await tab.wait("roster && roster.online===3","both players")
      await tab.evaluate('document.querySelectorAll(".roles button")['+(index+1)+'].click(); document.querySelectorAll(".modes button")[2].click(); document.querySelector(".lobby-actions button").click()')
    }
    await first.wait("roster.phase===1 && mode===2 && roster.roles[0]===1 && roster.roles[1]===2 && confirmed>0","live match")
  }else{
    await first.evaluate('document.querySelector("#cards button").click()')
    await first.wait("confirmed===1 && state[5]===1","private bid")
    assert.ok(await other.evaluate("ready && seat===1 && state[5]===0"))
    const full=await profile.open(url)
    await full.text("All local players are open")
    assert.ok(await full.evaluate("!socket"))
    await full.close()
  }
  // With a hole at slot zero, a reload must keep the second tab on slot one.
  await first.close()
  await other.evaluate("sessionStorage.setItem('reloaded','yes');globalThis.oldPage=true")
  await other.reload()
  await other.wait("!globalThis.oldPage && sessionStorage.reloaded && ready && seat===1 && history.state.devSlot===1","reload pinned second tab")
  const recovered=fps ? "roster.phase===1 && mode===2 && roster.roles[0]===1 && confirmed>10" : "confirmed===1 && state[5]===1"
  const returned=await profile.open(url)
  await returned.wait("ready && seat===0 && "+recovered,"recover after tab close")
  assert.ok(await other.evaluate("ready && seat===1"))
  if(fps){
    await returned.wait("roster.online===3","return to existing team")
    await profile.close()
    console.log(JSON.stringify({dev:true,heroes:true,impaired:true,returnedToPayload:true,lostWelcome:true}))
    return
  }
  await profile.close()
  // A fresh browser process must be able to open both players concurrently.
  const restarted=browser(0)
  const tabs=await Promise.all([restarted.open(url),restarted.open(url)])
  await Promise.all(tabs.map(t=>t.wait("ready","simultaneous resume")))
  const seats=await Promise.all(tabs.map(t=>t.evaluate("seat")))
  assert.deepEqual([...seats].sort(),[0,1])
  const owner=tabs[seats.indexOf(0)], opponent=tabs[seats.indexOf(1)]
  await owner.wait(recovered,"private bid on restart")
  assert.ok(await opponent.evaluate("state[5]===0"))
  await opponent.evaluate('document.querySelector("#cards button").click()')
  for(const tab of tabs)await tab.wait("state[0]===2 && state[3]===1 && state[4]===2","both resume and reveal")
  await owner.close()
  // Copy a valid ciphertext into the other slot. Neither can authenticate.
  await opponent.evaluate(`const [x,y]=Object.keys(localStorage)
    const backup=localStorage.getItem(x)
    localStorage.setItem(x,localStorage.getItem(y))
    localStorage.setItem(y,backup)`)
  const damaged=await restarted.open(url)
  await damaged.text("Cannot recover this local player")
  assert.ok(await damaged.evaluate("!socket && !ready"))
  assert.ok(await opponent.evaluate("ready && seat===1"))
  await restarted.close()
  console.log(JSON.stringify({dev:true,privateBidRecovered:true,lostWelcome:true,fullBlocked:true,
    simultaneousRestart:true,slotSwapRejected:true,roundCompleted:true}))
}
async function integrationPlay(name){
  assert.ok(["auction","corridor"].includes(name))
  const live=name==="corridor"
  execFileSync("python3",["tests/integration.py","--out",join(cwd,"trials")],{env:{...env,ROBIO:binary}})
  renameSync(join(cwd,"trials",name,"robio-game"),join(cwd,"arena"))
  const {pin,install}=certificates()
  install("first")
  let game=await host()
  const a=browser(0,pin), b=browser(1,pin)
  const first=await a.open(game.url)
  const view=(tab,values)=>tab.wait('ready && state.join(",")==="'+values+'"',"authorized view")
  const click=(tab,i)=>tab.evaluate('document.querySelectorAll("button")['+i+'].click()')
  await first.online(0)
  if(live){
    await click(first,0)
    await view(first,[1,2,1,0,0,0])
    await click(first,2)
    await view(first,[2,2,0,0,1,1])
    await click(first,0)
    await view(first,[3,3,0,0,1,1])
  }else{
    await click(first,4)
    await view(first,[7,5,0,0])
  }
  const second=await b.open(game.url)
  await second.online(1)
  if(live){
    await view(second,[0,5,2,0,0,0])
    await click(second,0)
    await view(second,[1,4,0,3,0,0])
    await view(first,[3,3,0,4,1,1])
    await click(first,3)
  }
  await view(first,live?[4,3,0,4,0,1]:[7,5,0,0])
  await view(second,live?[2,4,0,3,1,0]:[9,0,0,0])
  await b.close()
  const done=await game.stop()
  game=await host()
  assert.ok(game.ready.reopened && game.ready.restoredTick===done.matchTick)
  const c=browser(1,pin)
  const guest=await c.open(game.url)
  await guest.online(1)
  await first.wait("ready && confirmed>0 && retries===0","first client reconnected")
  await view(first,live?[4,3,0,4,0,1]:[7,5,0,0])
  await view(guest,live?[2,4,0,3,1,0]:[9,0,0,0])
  if(live){
    await first.evaluate("send([3,4])")
    await first.wait("confirmed===5","stale transfer acknowledged")
    await view(first,[4,3,0,4,0,1])
    await click(guest,3)
    await view(first,[5,3,0,4,1,1])
    await view(guest,[3,4,0,3,0,0])
  }else{
    await click(guest,8)
    await view(guest,[0,9,2,9])
    await view(first,[7,5,2,9])
  }
  await a.close()
  await c.close()
  const end=await game.stop()
  assert.equal(run("replay","state/match.rbj","--project","arena").journalHash,end.journalHash)
  console.log(JSON.stringify({game:name,lateJoin:true,privateViews:true,reopened:true,replay:true}))
}

async function groupPlay(){
  const started=performance.now()
  const {pin,install,check}=certificates()
  install("first")
  run("init","arena","--example",cards?"cards":"heroes",...(isolate?["--isolate"]:[]))
  const file=join(cwd,"arena","robio.json")
  const manifest=JSON.parse(readFileSync(file))
  manifest.checkpoint.intervalTicks=cards?1:30
  manifest.requireContract=true
  writeFileSync(file,JSON.stringify(manifest))
  let game=await host()
  const url=game.url
  await check(game.ready.origin,'first')
  const a=browser(0,pin), b=browser(1,pin)
  const bad=await a.open(url.slice(0,-1)+(url.endsWith("0")?"1":"0"))
  await bad.text("Invalid group link")
  await bad.close()
  run("room","pause-drop-in","state")
  let first=await a.open(url)
  await first.text("New guests paused")
  assert.equal(status().matchRequests,0)
  assert.equal(await first.evaluate("localStorage.length"),0)
  run("room","resume-drop-in","state")
  await first.reload()
  await first.online(0)
  const duplicate=await a.open(url)
  await duplicate.text("This seat is open")
  assert.equal(status().matchRequests,1)
  await duplicate.close()
  // Restore an already claimed seat on navigation with the URL fragment gone.
  const before=status().journalUsage.accessRecords
  await first.reload()
  await first.wait("document.readyState==='complete' && ready && seat===0","reload")
  const second=await b.open(url,true)
  await second.online(1)
  assert.equal(await second.evaluate('[WebSocket.name,sessionStorage.placement,sessionStorage.welcome].join(",")'),"GuestSocket,lost,lost")
  assert.ok(status().seats[1].recoveredWelcomes>=1)
  await first.online(0)
  assert.ok(status().journalUsage.accessRecords>=before+5)
  for(const [index,tab] of [first,second].entries()){
    assert.ok(await tab.evaluate('localStorage.length===1 && Object.values(localStorage).every(v=>/^[0-9a-f]{124}$/.test(v)&&!v.includes(room)&&!v.includes(history.state.robioGroup.split("=")[1].split(".")[0]))'))
    if (cards) continue
    await tab.wait("roster && roster.online===3","both players")
    await tab.evaluate('document.querySelectorAll(".roles button")['+index+'].click(); document.querySelectorAll(".modes button")[2].click(); document.querySelector(".lobby-actions button").click()')
  }
  if(cards){
    await first.evaluate('document.querySelector("#cards button").click()')
    await first.wait("confirmed===1 && state[5]===1","concealed bid")
    assert.ok(await second.evaluate('state.join(",")==="1,0,0,0,0,0,2,3,5"'))
  }else{
    await first.wait("roster.phase===1 && mode===2 && confirmed>40","live Payload")
    await second.wait("confirmed>40","guest acknowledgements")
  }
  const firstPlayMs=Math.round(performance.now()-started)
  // New connections must get a verified replacement chain while existing
  // games remain live. Reload just one tab to force a fresh browser join.
  const prior=status()
  install("second")
  const renewal=run("room","reload-tls","state")
  assert.ok(renewal.tlsRenewed && renewal.previousSha256===game.ready.certificateSha256)
  assert.equal(status().journalUsage.accessRecords,prior.journalUsage.accessRecords+1)
  assert.equal(status().connected,2)
  await check(game.ready.origin,"second")
  const updated=run("invite","state","--drop-in")
  assert.ok(updated.client===url && updated.certificateSha256===renewal.certificateSha256)
  await second.reload()
  await second.online(1)
  if(cards){
    assert.ok(await second.evaluate('state.join(",")==="1,0,0,0,0,0,2,3,5"'))
  }else{
    await first.wait("ready && confirmed>"+prior.seats[0].ack,"ack during renewal")
  }
  const beforeRestart=status()
  await game.stop()
  game=await host()
  assert.equal(game.ready.certificateSha256,renewal.certificateSha256)
  assert.ok(game.ready.reopened && game.url===url && game.ready.journalUsage.gameCheckpoint.restoredFromTick!==null)
  if(cards){
    await first.wait("ready && confirmed===1 && state[5]===1","restored bid")
    await second.online(1)
    assert.ok(await second.evaluate('state.join(",")==="1,0,0,0,0,0,2,3,5"'))
  } else for(const [index,tab] of [first,second].entries()){
    await tab.wait("ready && confirmed>"+(beforeRestart.seats[index].ack+20),"live reconnect")
  }
  await a.close()
  // Reopen the exact link from a fresh process using the previous profile.
  await sleep(Math.max(0,(game.ready.dropInExpiresAt+1)*1000-Date.now()))
  const c=browser(0,pin)
  first=await c.open(url)
  await first.online(0)
  if(cards){
    await first.wait("confirmed===1 && state[5]===1","recovered private bid")
    await second.evaluate('document.querySelector("#cards button").click()')
    for(const tab of [first,second])await tab.wait("confirmed===1 && state[0]===2 && state[3]===1 && state[4]===2","joint reveal")
  }
  const healthy=status()
  assert.equal(healthy.connected,2)
  assert.equal(healthy.matchRequests,2)
  // The original invitation is expired. The two claimed profiles can
  // rematch and return to their own seat without any new reservation.
  assert.equal(healthy.matchNumber,1)
  for(const tab of [first,second])await tab.evaluate("globalThis.oldSocket=socket;true")
  const again=healthy.rematchNext.slice(1,-1)
  const rematch=run(...again)
  assert.ok(rematch.started && rematch.matchNumber===2 && rematch.tick===0)
  for(const [i,tab] of [first,second].entries()){
    await tab.wait("ready && seat==="+i+" && "+(cards?"confirmed===0":"roster.phase===0"),"rematch connection")
    assert.ok(await tab.evaluate("socket===globalThis.oldSocket"))
    if(cards){
      const hand=i===0?"1,4,6":"2,3,5"
      assert.ok(await tab.evaluate('confirmed===0 && state.join(",")==="1,0,0,0,0,0,'+hand+'"'))
    }else{
      await tab.wait("roster.phase===0 && roster.round===0 && roster.online===3","rematch lobby")
    }
  }
  assert.equal(status().matchRequests,2)
  assert.equal(status().journalUsage.accessRecords,healthy.journalUsage.accessRecords+1)
  assert.equal(run(...again).started,false)
  assert.equal(status().connected,2)
  if(cards){
    await first.evaluate('document.querySelectorAll("#cards button")[2].click()')
    await first.wait("confirmed===1 && state[5]===6","second match bid")
    assert.ok(await second.evaluate('state.join(",")==="1,0,0,0,0,0,2,3,5"'))
    for(let turn=1;turn<=3;turn++){
      if(turn>1)await first.evaluate('document.querySelector("#cards button").click()')
      await second.evaluate('document.querySelector("#cards button").click()')
      for(const tab of [first,second])await tab.wait("state[0]==="+(turn+1),"both clients received the reveal")
    }
    for(const tab of [first,second]){
      assert.equal(await tab.evaluate('document.querySelector("#round").textContent'),"Player 2 wins · 2–1")
      assert.deepEqual(await tab.evaluate('Array.from(document.querySelectorAll("#result div"), n => n.textContent.trim())'),["Player 1 1","Player 2 2"])
      assert.ok(await tab.evaluate('document.querySelector("#robio-invite").getBoundingClientRect().height < 64'))
      assert.ok(await tab.evaluate('document.querySelector("#result").getBoundingClientRect().height > 0 && document.querySelector("#result").getBoundingClientRect().bottom <= innerHeight'))
    }
  } else {
    for(const tab of [first,second])await tab.evaluate('document.querySelectorAll(".modes button")[1].click(); document.querySelector(".lobby-actions button").click()')
    for(const tab of [first,second]){
      await tab.wait("roster.phase===1 && mode===1 && confirmed>40","rematch CTF")
    }
    const third=run(...status().rematchNext.slice(1,-1))
    assert.ok(third.started && third.matchNumber===3 && third.tick===0)
    for(const [i,tab] of [first,second].entries()){
      await tab.wait("ready && roster.phase===0 && roster.round===0 && roster.online===3","Slayer lobby")
      assert.ok(await tab.evaluate("socket===globalThis.oldSocket && seat==="+i))
      await tab.evaluate('document.querySelectorAll(".roles button")['+i+'].click(); document.querySelectorAll(".modes button")[0].click(); document.querySelector(".lobby-actions button").click()')
    }
    for(const tab of [first,second]){
      await tab.wait("roster.phase===1 && mode===0 && roster.roles[0]===0 && roster.roles[1]===1 && confirmed>40","rematch Slayer")
    }
  }
  const late=browser(2,pin)
  const denied=await late.open(url)
  await denied.text("Group invitation expired")
  await late.close()
  assert.equal(status().matchRequests,2)
  await first.evaluate('localStorage.setItem(localStorage.key(0),"00")')
  await first.close()
  const broken=await c.open(url)
  await broken.text("Cannot recover this seat")
  assert.equal(status().matchRequests,2)
  run("room","revoke","state","--seat","1")
  await second.text("Seat released or revoked")
  assert.equal(status().matchRequests,2)
  await c.close()
  await b.close()
  const done=await game.stop()
  const replay=run("replay","state/match.rbj","--project","arena")
  assert.equal(replay.journalHash,done.journalHash)
  assert.equal(replay.partyRecords,2)
  assert.equal(replay.matchNumber,cards?2:3)
  assert.equal(replay.matchTick,done.matchTick)
  assert.equal(replay.ticks,done.ticks)
  console.log(JSON.stringify({group,cards,firstPlayMs,profiles:2,lostAssignment:true,lostWelcome:true,duplicateBlocked:true,expiredResume:true,
    corruptedRecordRejected:true,revoked:true,assignments:replay.partyRecords,ticks:replay.ticks,
    acks:healthy.seats.slice(0,2).map(s=>s.ack),matches:replay.matchNumber,sameSocket:true,liveTlsRenewal:true,verifiedChain:true,replayVerified:true}))
}
try {
  if(custom)await integrationPlay(custom)
  else if(process.argv.includes("--royale"))await royalePlay()
  else if(process.argv.includes("--catalog")) await catalogPlay()
  else if(process.argv.includes("--lan")) await browserLan()
  else if(process.argv.includes("--new-game")) await newGamePlay()
  else if(process.argv.includes("--dev")) await devPlay()
  else await groupPlay()
} finally {
  await Promise.allSettled([...running].map(async proc=>{
    const end=once(proc,"exit")
    proc.kill()
    const timer=setTimeout(()=>proc.kill("SIGKILL"),5000)
    try{await end}finally{clearTimeout(timer)}
  }))
  rmSync(cwd,{recursive:true,force:true})
}
