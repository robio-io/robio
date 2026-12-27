// SPDX-License-Identifier: MPL-2.0
// Node 22+. Run the generated browser script over real WebSockets.
// Supply only DOM/painting stubs and a local animation clock.
import assert from "node:assert/strict"
import { spawn, execFileSync } from "node:child_process"
import { once } from "node:events"
import { mkdirSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs"
import { tmpdir } from "node:os"
import { join } from "node:path"
import { createInterface } from "node:readline"
import { test } from "node:test"
import { setTimeout as sleep } from "node:timers/promises"
import vm from "node:vm"
import {client, waitFor} from "./browser_client.mjs"

const runtime = process.env.ROBIO || "target/debug/robio"
const sync = readFileSync("examples/duel/sync.js", "utf8")
const { Prediction, RemoteHistory } = vm.runInNewContext(sync + "\n;({ Prediction, RemoteHistory })")
const pose = (x, life=1) => ({x,y:500,heading:0,hp:100,life})

// Use the same input scheduler as the generated Heroes and team clients.
const team=readFileSync("examples/teams/client.html","utf8").split("<script>")[1]
const InputPacer=vm.runInNewContext(team+"\n;InputPacer",{
  document:{querySelector:()=>({getContext(){}})},requestAnimationFrame(){}
})

test("team prediction retains sub-unit motion and turns at all benchmark rates",()=>{
  const advance=vm.runInNewContext(sync+";move")
  for(const hz of [30,60,128]){
    const player=pose(100)
    for(let i=0;i<hz;i++)advance(player,1,hz)
    assert.equal(player.x,340)
    assert.equal(player.y,500)
    for(let i=0;i<hz;i++)advance(player,8,hz)
    assert.equal(player.heading,90)
    for(let i=0;i<hz;i++)advance(player,1,hz)
    assert.equal(player.y,740)
  }
})

test("leaving the lobby or resuming a tab starts a full input interval",()=>{
  // Exercise the generated frame scheduler without needing to paint a scene.
  const scheduler=team.slice(team.indexOf("function frame(now)"),team.indexOf("    let bits=local.player.hp"))
  const next=vm.runInNewContext(
    "let local=true, ready=true, roster={phase:1}, nextInput, settings;"+
    scheduler+"}}; (hz,deadline,now)=>{settings={hz};nextInput=deadline;frame(now);return nextInput}",
    {requestAnimationFrame(){}})
  for(const hz of [30,60,128]){
    const dt=1000/hz
    assert.equal(next(hz,0,5000),5000+dt)
    assert.equal(next(hz,5000,5001),5000+dt)
    assert.equal(next(hz,5010,5000),5010)
  }
})

test("team pacing drains an uplink backlog without renumbering sent inputs",()=>{
  const dt=1000/30
  // Fixed-step host, 50 ms each way. One upstream stall queues three
  // additional commands. Later packets cannot overtake the delayed frame.
  function simulate(control,stall,delay=3,steps=240){
    const pacer=new InputPacer(30)
    const inFlight=[]
    let seq=0, tick=0, holds=0
    for(let i=0;i<steps;i++){
      const now=i*dt
      while(inFlight.length && inFlight[0].arrival<=now){
        const a=inFlight.shift()
        pacer.confirm(a.tick,a.seq,a.arrival)
      }
      if(control && pacer.hold(1,now)){
        holds++
        continue
      }
      pacer.submit(++seq,1,now)
      tick=Math.max(tick+1, i+2+(i===stall ? delay : 0))
      inFlight.push({seq,tick,arrival:tick*dt+50})
    }
    return [pacer.ackMs,holds,seq]
  }
  // A half-second pause may straddle the timing window. Keep the
  // previous floor until every excess command has been drained.
  for(const stall of [149,450,599,600]){
    assert.deepEqual(simulate(true,stall,15,1200),[117,15,1185])
  }
  for(const stall of [20,149,150]){
    assert.deepEqual(simulate(false,stall),[217,0,240])
    assert.deepEqual(simulate(true,stall),[117,3,237])
  }
})

test("team pacing ignores return-path jitter, coalesced ACKs and control changes",()=>{
  const p=new InputPacer(30)
  const at=i=>i*1000/30
  for(let i=1;i<=15;i++){
    p.submit(i,1,at(i))
    if(i%3===0)p.confirm(i+3,i,at(i)+100+i*15)
    assert.equal(p.hold(1,at(i)),false)
  }
  assert.equal(p.sent.size,0)
  assert.equal(p.ackMs,325)
  for(let i=16;i<=19;i++){
    p.submit(i,1,at(i))
    p.confirm(i+4,i,at(i)+150)
  }
  assert.equal(p.hold(0,800),false)
  assert.equal(p.hold(17,800),false)
  assert.equal(p.hold(1,800),true)
  assert.equal(p.hold(1,801),false)
  p.submit(20,1,11000)
  p.confirm(900,20,11100)
  assert.equal(p.hold(1,11101),false)
  for(let i=1;i<=6;i++){
    p.submit(20+i,1,11000+at(i))
    p.confirm(900+i,20+i,11100+at(i))
    assert.equal(p.hold(1,11100+at(i)),false)
  }
})

test("128 Hz repeated uplink stalls drain without changing edge or turn submissions",()=>{
  const hz=128, dt=1000/hz
  const p=new InputPacer(hz)
  const inFlight=[], ages=[]
  let seq=0, service=0, holds=0, prev, deadline=0
  const count=hz*40
  for(let i=0;i<count;i++){
    const now=i*dt
    while(inFlight[0]?.arrival<=now){
      const a=inFlight.shift()
      p.confirm(a.tick,a.seq,a.arrival)
      ages.push(a.arrival-a.sent)
    }
    const bits=(i%64<32?1:2)|(i%53<5?16:0)|(i%67<2?4:0)
    const hold=p.hold(bits,now)
    if(bits!==prev || bits&12)assert.equal(hold,false)
    prev=bits
    if(hold){holds++;continue}
    if(i%166===80)deadline=i+11
    p.submit(++seq,bits,now)
    service=Math.max(service+1,i+2,deadline+2)
    inFlight.push({seq,tick:service,sent:now,arrival:(service+1.25)*dt})
  }
  for(const a of inFlight)p.confirm(a.tick,a.seq,a.arrival)
  assert.equal(p.sent.size,0)
  assert.equal(holds+seq,count)
  assert(holds/count<.09,'excessive input suppression')
  ages.sort((a,b)=>a-b)
  assert(ages[Math.floor(ages.length/2)]<45,'persistent queue')
})

test("pacing respects new lives and vacant slots on slow displays",()=>{
  const p=new InputPacer(128), dt=1000/128
  for(let i=0;i<12;i++){
    p.submit(i+1,1,i*dt,3)
    p.confirm(i+(i<4?2:7),i+1,(i+8)*dt)
  }
  assert.equal(p.hold(1,20*dt,4),false)
  assert.equal(p.hold(1,20*dt,3),true)
  // At half the simulation frequency the remaining queue drains on its own.
  const slow=new InputPacer(128)
  for(let i=0;i<30;i++){
    const now=i*2*dt
    if(i>=5)slow.confirm(2*(i-5)+(i<10?1:5),i-4,now)
    assert.equal(slow.hold(1,now,3),false)
    slow.submit(i+1,1,now,3)
  }
})

test("60 Hz crossover changes only the stall threshold and cannot suppress a control change",()=>{
  const p=new InputPacer(60), dt=1000/60
  assert.equal(p.stallThreshold,2)
  p.stallThreshold=.95
  p.submit(1,1,0,1)
  p.confirm(3,1,3*dt)
  for(let i=1;i<=3;i++)p.submit(i+1,1,i*dt,1)
  p.confirm(4,1,4*dt)
  assert.equal(p.hold(2,4*dt,1),false)
  assert.equal(p.hold(1,4*dt,2),false)
  assert.equal(p.hold(1,4*dt,1),true)
  assert.equal(p.hold(1,5*dt,1),false)
  assert.deepEqual([...p.sent.keys()],[2,3,4])
})

test("empty host ticks start recovery before a stalled command commits",()=>{
  const p=new InputPacer(128), dt=1000/128
  p.submit(1,1,0)
  p.confirm(3,1,3*dt)
  p.submit(2,1,dt)
  p.submit(3,1,2*dt)
  p.submit(4,1,3*dt)
  p.confirm(4,1,4*dt)
  assert.equal(p.hold(1,4*dt),false)
  p.submit(5,1,4*dt)
  p.confirm(5,1,5*dt)
  assert.equal(p.hold(1,5*dt),true)
  assert.equal(p.hold(1,6*dt),false)
  assert.deepEqual([...p.sent.keys()],[2,3,4,5])
})

test("a sustained change in route delay backs off then recovers on return",()=>{
  const hz=128, dt=1000/hz
  const p=new InputPacer(hz), incoming=[]
  let seq=0, service=0, holds=0
  for(let i=0;i<hz*20;i++){
    const now=i*dt
    while(incoming[0]?.at<=now){
      const a=incoming.shift()
      p.confirm(a.tick,a.seq,a.at)
    }
    if(p.hold(1,now)){
      holds++
      continue
    }
    p.submit(++seq,1,now)
    const due=i+(i>=hz && i<12*hz?11:2)
    while(service+1<due){
      ++service
      incoming.push({tick:service,seq:seq-1,at:(service+2)*dt})
    }
    ++service
    incoming.push({tick:service,seq,at:(service+2)*dt})
  }
  assert(holds<45,"over-corrected a stable route")
  assert(p.ackMs<40,"failed to drain after the shorter route returned")
})

test("a second stall on an already slower route still signals unused ticks",()=>{
  const p=new InputPacer(128), dt=1000/128, updates=[]
  let seq=0, service=0, held=0
  for(let i=0;i<450;i++){
    const now=i*dt
    while(updates[0]?.at<=now){
      const a=updates.shift()
      p.confirm(a.tick,a.seq,a.at)
    }
    if(p.hold(1,now)){
      if(i>=370)held++
      continue
    }
    p.submit(++seq,1,now)
    // First the uplink grows by eight ticks. Once stable, an ordered
    // burst blocks the stream through the end of this sample.
    const due=i<64?i+2:i<350?i+10:460
    while(service+1<due){
      ++service
      updates.push({tick:service,seq:seq-1,at:(service+2)*dt})
    }
    ++service
    updates.push({tick:service,seq,at:(service+2)*dt})
  }
  assert(held>=30 && held<=40,"missed the second stall or held too often")
})

test("a half-rate display already leaves recovery slots during an uplink freeze",()=>{
  const p=new InputPacer(128), dt=1000/128
  p.submit(1,1,0)
  p.confirm(2,1,2*dt)
  for(let i=1;i<48;i++){
    const at=2*i*dt
    if(i>1)p.confirm(2*i-1,1,at-dt)
    p.confirm(2*i,1,at)
    assert.equal(p.hold(1,at),false)
    p.submit(i+1,1,at)
  }
})

test("equal return bursts alone never trigger input pacing",()=>{
  for(const hz of [30,60,128]){
    const p=new InputPacer(hz), dt=1000/hz
    let seq=0
    for(let i=0;i<12*hz;i++){
      const now=i*dt
      assert.equal(p.hold(1,now),false)
      p.submit(++seq,1,now)
      if(seq%12===0){
        for(let id=seq-11;id<=seq;id++)p.confirm(id+2,id,now+dt*4)
      }
    }
  }
})

test("the Heroes ready lease renews inside three seconds at every supported benchmark rate",()=>{
  const heroes=readFileSync("examples/teams/heroes.js","utf8")
  const start=heroes.indexOf("function lobbyIntent(")
  const body=heroes.slice(start,heroes.indexOf("function heroIntent(",start))
  for(const hz of [30,60,128]){
    let t=0
    const refresh=[]
    const lobby=vm.runInNewContext(
      "let choice=0,vote=0,locked=true,lastVote=null,refreshAt=0;"+body+";lobbyIntent",
      {performance:{now:()=>1000*t/hz},settings:{hz},send:()=>refresh.push(t)})
    for(;t<=10*hz;++t)lobby(1)
    assert(refresh.length>=9)
    assert(refresh.slice(1).every((n,i)=>n-refresh[i]<=hz+1))
  }
})

test("reconcile replays only outstanding commands and resets on a life change", () => {
  const p = new Prediction()
  p.confirm(pose(200), 0)
  p.submit(1,1)
  p.submit(2,1)
  assert.equal(p.player.x,216)
  assert.equal(p.confirmed.x,200)
  p.confirm(pose(206),1)
  assert.equal(p.pending.length,1)
  assert.equal(p.player.x,214)
  assert.equal(p.replayed,1)
  assert.equal(p.corrections,1)
  p.confirm(pose(200,2),1)
  assert.equal(p.player.x,200)
  assert.equal(p.pending.length,0)
  p.submit(3,1)
  p.confirm({...pose(200,2),hp:0},2)
  assert.equal(p.pending.length,0)
})

test("interpolation uses a fractional sample, wraps yaw, holds and never bridges a respawn", () => {
  const r = new RemoteHistory(30,100)
  r.push(10,{...pose(20),heading:359},0)
  r.push(13,{...pose(50),heading:1},100)
  r.push(12,pose(999),105)
  const s=r.sample(150)
  assert.deepEqual([s.pose.x,s.pose.heading,s.left,s.span,s.fraction],[35,0,10,3,128])
  assert.equal(r.sample(400).pose.x,50)
  assert.equal(r.holds,1)
  r.push(22,pose(800,2),400)
  assert.equal(r.sample(450).pose.x,50)
  assert.equal(r.sample(500).pose.x,800)
  r.enabled=false
  r.push(23,pose(810,2),533)
  assert.equal(r.sample(533).pose.x,810)
})

async function arena(t,example,impaired=true) {
  const root=mkdtempSync(join(tmpdir(),"robio arena "))
  execFileSync(runtime,["init",root,"--example",example])
  const html=readFileSync(join(root,"client.html"),"utf8")
  const server=spawn(runtime,["dev",root,"--json",...(impaired?["--rtt-ms","120","--jitter-ms","20",
    "--loss-pct","5","--reorder-pct","10","--max-rewind-ms","500"]:[])],{stdio:["ignore","pipe","inherit"]})
  const clients=[]
  t.after(async()=>{
    clients.forEach(c=>c.close())
    if (server.exitCode===null){
      const exit=once(server,"exit")
      server.kill()
      await exit
    }
    rmSync(root,{recursive:true,force:true})
  })
  const lines=createInterface({input:server.stdout})
  const [line]=await once(lines,"line")
  const ready=JSON.parse(line)
  return {ready,html,clients}
}

test("two generated arena clients predict, settle, rewind and resume over impaired sockets", async t=>{
  const {ready,html,clients}=await arena(t,"duel")
  const a=client(ready.client,html)
  clients.push(a)
  await waitFor(()=>a.run("ready && displayed"))
  const b=client(ready.client,html)
  clients.push(b)
  await waitFor(()=>b.run("ready && displayed"))
  a.run("keys.add('KeyW')")
  await waitFor(()=>a.run("local.pending.length >= 3"))
  a.run("keys.clear()")
  assert.ok(a.run("local.player.x>local.confirmed.x"))
  await waitFor(()=>a.run("local.pending.length===0"))
  assert.ok(a.run("local.player.x===local.confirmed.x && local.replayed>0"))
  await waitFor(()=>b.run("displayed.pose.x")===a.run("local.player.x"))
  assert.ok(b.run("remote.blends>0"))
  const before=a.run("local.corrections")
  a.element("error").onclick()
  await waitFor(()=>a.run("local.corrections")>before)
  a.element("predict").onclick()
  a.run("keys.add('KeyS')")
  await waitFor(()=>a.run("local.pending.length>0"))
  a.run("keys.clear()")
  assert.ok(a.run("local.player.x===local.confirmed.x"))
  a.element("predict").onclick()
  await waitFor(()=>a.run("local.pending.length===0"))
  a.run("keys.add('Space')")
  await waitFor(()=>a.run("local.pending.length>0"))
  a.run("keys.clear()")
  await waitFor(()=>a.run("lastShot===1"))
  assert.match(a.element("shot").textContent,/Hit · [1-9].*ms rewind/)
  await waitFor(()=>b.run("local.player.hp===50"))
  b.element("strafe").onclick()
  await waitFor(()=>a.run("displayed.pose.y !== 500 && displayed.fraction>0"))
  const old=a.run("ticket.join(',')")
  a.run("socket.close()")
  await waitFor(()=>a.run("ready && ticket.join(',')")!==old && a.run("ready"))
  assert.ok(a.run("seat===0 && local.pending.length===0 && sequence===local.ack"))
})

test("twelve Payload browsers predict and interpolate on an impaired link", async t=>{
  const {ready,html,clients}=await arena(t,"payload")
  for(let i=0;i<12;i++){
    const c=client(ready.client,html)
    clients.push(c)
    await waitFor(()=>c.run("ready && displayed"))
    assert.equal(c.run("seat"),i)
    assert.match(c.element("mode").textContent,/Payload/)
    assert.equal(c.run("displayed.pose.length"),12)
  }
  const a=clients[0]
  a.run("keys.add('KeyW');keys.add('Space')")
  await waitFor(()=>a.run("local.player.x>local.confirmed.x && local.replayed>0"))
  a.run("keys.clear()")
  await waitFor(()=>clients.every(c=>c.run("local.ack>0 && remote.blends>0 && cart>200")))
  await waitFor(()=>a.run("local.player.x===local.confirmed.x && local.player.x>110"))
})

test("royale browser predicts, reconciles and renders private opponents on an impaired link",async t=>{
  const {ready,html,clients}=await arena(t,"royale")
  const a=client(ready.client,html)
  clients.push(a)
  await waitFor(()=>a.run("ready && displayed && seen.size>0"))
  assert.ok(a.run("state.length===19+6*seen.size && seen.size<99 && !seen.has(seat)"))
  a.run("keys.add('KeyD');keys.add('Space')")
  await waitFor(()=>a.run("local.player.x>local.confirmed.x && local.pending.length>=3"))
  a.run("keys.clear()")
  await waitFor(()=>a.run("local.ack>3 && remote.blends>0 && local.player.x===local.confirmed.x && local.confirmed.x>253"))
  assert.ok(a.run("displayed.pose instanceof Map && local.replayed>0"))
  assert.match(a.element("stats").textContent,/120 ms RTT/)
})

test("sealed lab choices stay private and simultaneous scores reach both browsers",async t=>{
  const {ready,html,clients}=await arena(t,"triangle",false)
  const a=client(ready.client,html)
  clients.push(a)
  await waitFor(()=>a.run("ready"))
  const b=client(ready.client,html)
  clients.push(b)
  await waitFor(()=>b.run("ready"))
  for(let round=1;round<=2;round++){
    a.run("buttons[0].onclick()")
    await waitFor(()=>a.run("state[4]===1"))
    assert.ok(a.run("buttons.every(b=>b.disabled)"))
    assert.ok(b.run("!state[4] && !buttons[2].disabled"))
    b.run("buttons[2].onclick()")
    await waitFor(()=>clients.every(c=>c.run("current")==round))
    assert.ok(clients.every(c=>c.run("state[5]")==round))
  }
  assert.ok(clients.every(c=>c.element("phase").textContent==="Player 1 wins"))
})

test("hero lobby selects a mode and starts a live match over an impaired link",async t=>{
  const {ready,html,clients}=await arena(t,"heroes")
  const player=client(ready.client,html)
  clients.push(player)
  await waitFor(()=>player.run("ready && roster && roster.phase===0"))
  assert.equal(player.run("roster.minimum"),1)
  await waitFor(()=>player.run("roster.online===1 && sequence===1"))
  assert.match(player.run("hint.textContent"),/Bots fill open seats/)
  await sleep(250)
  assert.equal(player.run("sequence"),1)
  player.run("options[2].onclick(); options[4].onclick(); action.onclick()")
  await waitFor(()=>player.run("roster.mask===1 && roster.roles[0]===2"))
  await waitFor(()=>player.run("roster.phase===1 && mode===1 && local.player.life===2"))
  player.run("keys.add('KeyE')")
  await waitFor(()=>player.run("roster.cooldown[0]>0"))
  assert.equal(player.run("roster.round"),1)
  assert.ok(player.run("panel.hidden"))
})

test("a resumed client requires one welcome for the requested seat and a fresh full view",()=>{
  const room="f".repeat(32)
  const source=readFileSync("examples/client.js","utf8")
  function open(){
    const context=vm.createContext({
      protocol:1, location:new URL("https://127.0.0.1:8443/#join:"+room),
      document:{querySelector(){return {}}},
      history:{state:{room,ticket:[1,...Array(16).fill(7)]},replaceState(v){this.state=v}},
      WebSocket:class {close(){this.closed=true}},
      draw(){context.rendered=true}
    })
    vm.runInContext(source,context)
    return {
      push(bytes){context.message=Uint8Array.from(bytes);vm.runInContext("socket.onmessage({data:message.buffer})",context)},
      get closed(){return !!vm.runInContext("socket.closed",context)},
      get rendered(){return !!context.rendered}
    }
  }
  const welcome=[2,1,1,2,0,...Array(16).fill(8),1]
  const full=[3,1,0,0,0,0,0,0,0,42]
  for(const frames of [[full],[[2,1,0,...welcome.slice(3)]],[welcome,welcome],[welcome,[9,...full.slice(1,9)]]]){
    const c=open()
    for(const frame of frames)c.push(frame)
    assert.ok(c.closed && !c.rendered)
  }
  const c=open()
  c.push(welcome)
  c.push(full)
  assert.ok(!c.closed && c.rendered)
  c.push([9,...full.slice(1,9),0,0,1,0,0,2])
  assert.ok(c.closed)
})

test("v2 sender bounds unacknowledged inputs and resumes on cumulative ACK",()=>{
  const context=vm.createContext({
    protocol:2, location:new URL("http://127.0.0.1:8443/#8443:"+"c".repeat(32)),
    document:{querySelector(){return {}}},history:{replaceState(){}},
    WebSocket:class {static OPEN=1;readyState=1;bufferedAmount=0;send(){}},
    draw(){}
  })
  const run=code=>vm.runInContext(code,context)
  run(readFileSync("examples/client.js","utf8"))
  run("socket.onmessage({data:Uint8Array.of(2,2,0,2,30,...Array(26).fill(0),1).buffer})")
  run("socket.onmessage({data:Uint8Array.of(3,0,0,0,0,0,0,0,0,42).buffer})")
  for(let i=1;i<=32;i++)assert.equal(run("send([1])"),i)
  assert.equal(run("send([1])"),undefined)
  run("socket.onmessage({data:Uint8Array.of(9,1,0,0,0,1,0,0,0).buffer})")
  assert.equal(run("send([1])"),undefined)
  run("socket.onmessage({data:Uint8Array.of(9,16,0,0,0,16,0,0,0).buffer})")
  assert.equal(run("send([1])"),33)
})

test("a signed game seats a party through pinned TLS relays, starts and replays",
  {timeout:30000}, t=>playSigned(t,false))
test("a signed game authenticates two opposing players through mutual TLS relays and replays",
  {timeout:30000}, t=>playSigned(t,true))

test("a durable pooled party reconnects after both export and mid-session restarts",
  {timeout:30000}, t=>playSigned(t,false,true))

async function playSigned(t,closed,durable=closed){
  const root=mkdtempSync(join(tmpdir(),"robio party "))
  const env={...process.env,ROBIO_HOME:join(root,"identity")}
  const project=join(root,"arena"), release=join(root,"release")
  const state=join(root,"room")
  const invites=durable?join(state,"room.robio-invites.json"):join(root,"match.robio-invites.json")
  const journal=join(durable?state:root,"match.rbj")
  const processes=[], clients=[]
  function runAs(env,...args){
    return JSON.parse(execFileSync(runtime,[...args,"--json"],{env,timeout:10000}))
  }
  const run=(...args)=>runAs(env,...args)
  const launch=(env,...args)=>launchWithInput(env,null,...args)
  async function launchWithInput(env,input,...args){
    const child=spawn(runtime,[...args,"--json"],{env,stdio:[input?"pipe":"ignore","pipe","inherit"]})
    if(input) child.stdin.end(input+"\n")
    const lines=createInterface({input:child.stdout})[Symbol.asyncIterator]()
    const stop=async()=>{
      if(child.exitCode===null && child.signalCode===null){
        const ended=once(child,"exit")
        child.kill()
        const [code]=await ended
        assert.equal(code,0)
      }
    }
    processes.push(stop)
    const ready=JSON.parse((await lines.next()).value)
    assert.equal(ready.event,"ready")
    return {ready,stop,lines}
  }
  t.after(async()=>{
    for(const c of clients.splice(0))c.close()
    for(const stop of processes.reverse())await stop()
    rmSync(root,{recursive:true,force:true})
  })
  run("init",project,"--example","heroes")
  const binary=Buffer.alloc(3*1024*1024+7,0xab)
  if(durable){
    const path=join(project,"robio.json")
    const manifest=JSON.parse(readFileSync(path,"utf8"))
    manifest.checkpoint.intervalTicks=30
    writeFileSync(path,JSON.stringify(manifest))
  }
  if(closed){
    const assets=join(project,"assets")
    mkdirSync(assets)
    const path=join(project,"robio.json")
    const manifest=JSON.parse(readFileSync(path,"utf8"))
    manifest.requireContract=true
    manifest.assets=["assets/game.js","assets/level.bin"]
    writeFileSync(path,JSON.stringify(manifest))
    const file=join(project,"client.html")
    const html=readFileSync(file,"utf8")
    writeFileSync(join(assets,"game.js"),html.split("<script>")[1].split("</script>")[0])
    writeFileSync(join(assets,"level.bin"),binary)
    writeFileSync(file,html.replace(/<script>[^]*?<\/script>/,'<script src="/assets/game.js"></script>'))
    assert.equal(run("check",project).assetCount,2)
    assert.equal(run("doctor",project).project.assetCount,2)
  }
  const identity=run("setup")
  const published=run("publish",project,"--out",release)
  assert.equal(published.developerId,identity.developerId)
  const roster=join(root,"members")
  const players=[0,1].map(i=>({...env,ROBIO_HOME:join(root,"user"+i)}))
  const ids=[]
  if(closed){
    mkdirSync(roster)
    for(const [i,profile] of players.entries()){
      const file=join(roster,i+".pem")
      const id=runAs(profile,"player","--out",file).playerId
      assert.equal(run("player","--inspect",file).playerId,id)
      ids.push(id)
    }
    assert.notEqual(ids[0],ids[1])
  }
  const admission=closed ? ["--roster",roster] : ["--pool","--teams","2"]
  const network=!closed?[]:env.ROBIO_TEST_LAN==="1"?["--lan"]:
    env.ROBIO_TEST_IPV6==="1"?["--bind","::1"]:[]
  const launchHost=()=>launch(env,"host",release,"--developer",identity.developerId,
    "--release-id",published.releaseId,"--port","0",...admission,...network,
    ...(durable?["--state",state]:["--journal",journal,"--invites",invites]),"--rtt-ms","120","--jitter-ms","20",
    "--loss-pct","5","--reorder-pct","10")
  let host=await launchHost()
  assert.equal(host.ready.roster,closed)
  if(network[0]==="--lan")assert.ok(!host.ready.url.startsWith("wss://127."))
  if(network[0]==="--bind")assert.ok(host.ready.url.startsWith("wss://[::1]"))
  const party=closed
    ? {seats:[0,1],commands:[0,1].map(i=>["robio","invite",invites,"--seat",String(i)])}
    : run("match",invites,"--players","2","--out",join(root,"squad files"))
  assert.deepEqual(party.seats,closed?[0,1]:[0,2])
  if(!closed){
    assert.equal(party.files.length,2)
    assert.equal(JSON.stringify(party).includes("roomKey"),false)
    if(durable){
      await host.stop()
      host=await launchHost()
      assert.equal(host.ready.reopened,true)
    }
    const retry=run("match",invites,"--players","2","--request-id",party.requestId)
    assert.equal(retry.reservation,party.reservation)
  }
  for(const index of party.seats.keys()){
    const saved=closed?run(...party.commands[index].slice(1),"--out",join(root,index+".robio-seat.json")):party.files[index]
    assert.equal(saved.seat,party.seats[index])
    assert.equal(saved.roomKey,undefined)
    if(closed)assert.equal(saved.playerId,ids[index])
    let relay
    if(durable && index===1){
      const secret=run("invite",state,"--seat",String(saved.seat),"--code",
        ...(closed?[]:["--reservation",party.reservation])).joinCode
      assert.ok(secret.startsWith("robio1_"))
      relay=await launchWithInput(players[index],secret,"join")
      assert.equal(relay.ready.contractId,host.ready.contractId)
      assert.ok(!JSON.stringify(relay.ready).includes(secret))
    }else{
      relay=await launch(players[index],...saved.next.slice(1))
    }
    assert.equal(relay.ready.certificateSha256,host.ready.certificateSha256)
    const page=await fetch(relay.ready.client)
    assert.ok(page.ok)
    assert.equal(relay.ready.assetCount,closed?2:0)
    let html=await page.text()
    if(closed){
      const get=name=>fetch(new URL(name,relay.ready.client))
      assert.match(page.headers.get("content-security-policy"),/script-src 'unsafe-inline' 'self';/)
      assert.match(html,/src="\/assets\/game.js"/)
      const script=await get("/assets/game.js")
      assert.match(script.headers.get("content-type"),/^text\/javascript/)
      html="<script>"+await script.text()+"</script>"
      const level=await get("/assets/level.bin")
      assert.equal(level.headers.get("content-type"),"application/octet-stream")
      assert.ok(Buffer.from(await level.arrayBuffer()).equals(binary))
      assert.equal((await get("/game.py")).status,404)
    }
    const c=client(relay.ready.client,html)
    clients.push(c)
    if(index===0){
      // Lose Welcome between the real TLS relay and page. The generated
      // reconnect path must repeat the same secret without any test help.
      c.run("socket.onmessage=()=>socket.close()")
    }
    await waitFor(()=>c.run("ready && roster"))
    assert.equal(c.run("seat"),party.seats[index])
  }
  if(!closed){
    const released=run(...party.release.slice(1))
    assert.deepEqual(released.retained,[0,2])
    assert.deepEqual(released.released,[])
  }
  if(durable){
    const old=clients.map(c=>c.run("ticket.join(',')"))
    const original=host.ready
    assert.equal(original.reopened,!closed)
    assert.equal(run("room","status",invites).seats[0].recoveredWelcomes,1)
    await host.stop()
    host=await launchHost()
    assert.equal(host.ready.reopened,true)
    assert.equal(host.ready.url,original.url)
    assert.equal(host.ready.certificateSha256,original.certificateSha256)
    await waitFor(()=>clients.every((c,i)=>c.run("ready") && c.run("ticket.join(',')")!==old[i]))
    assert.deepEqual(clients.map(c=>c.run("seat")),party.seats)
    if(!closed){
      const retry=run("match",invites,"--players","2","--request-id",party.requestId)
      assert.equal(retry.reservation,party.reservation)
      assert.deepEqual(run(...retry.release.slice(1)).retained,[0,2])
    }
  }
  for(const c of clients){
    await waitFor(()=>c.run("roster.online")===(closed?3:5))
    c.run("options[5].onclick();action.onclick()")
  }
  await waitFor(()=>clients.every(c=>c.run("roster.phase===1 && mode===2")))
  if(durable){
    // Cross a save boundary in active Payload play, then resume both
    // browsers through their existing relays and check the private baselines.
    const after=Math.max(...clients.map(c=>c.run("revisionSeen")))+32
    await waitFor(()=>clients.every(c=>c.run("revisionSeen")>=after))
    const old=clients.map(c=>c.run("ticket.join(',')"))
    await host.stop()
    host=await launchHost()
    const cache=host.ready.journalUsage.gameCheckpoint
    assert.equal(cache.rejectedAtRestore,false)
    assert.ok(cache.restoredFromTick>=after-32)
    assert.ok(cache.replayedSteps>=1 && cache.replayedSteps<=30)
    await waitFor(()=>clients.every((c,i)=>c.run("ready && roster.phase===1 && mode===2") &&
      c.run("ticket.join(',')")!==old[i] && c.run("revisionSeen")>=after))
    assert.deepEqual(clients.map(c=>c.run("seat")),party.seats)
  }
  const status=run("room","status",invites)
  assert.equal(status.connected,2)
  assert.equal(status.seats[0].recoveredWelcomes,durable?0:1)
  assert.ok(status.journalUsage.bytes>0 && status.traffic.snapshotBytes>0)
  for(const c of clients.splice(0))c.close()
  for(const stop of processes.slice(1))await stop()
  await host.stop()
  const stopped=JSON.parse((await host.lines.next()).value)
  assert.equal(stopped.event,"stopped")
  assert.equal(stopped.rejectedClients,0)
  assert.equal(stopped.recoveredWelcomes,durable?0:1)
  const replay=run("replay",journal,"--project",release)
  assert.equal(replay.journalHash,stopped.journalHash)
  assert.equal(replay.ticks,stopped.ticks)
  assert.equal(replay.rosterBound,closed)
  assert.equal(replay.durableSeats,durable)
  // Initial admission and two resumes, each rotating and confirming
  // one ticket per player. A durable pool also records its reservation.
  const grants = durable ? party.seats.length * 3 * 2 : 0
  assert.equal(replay.accessRecords,grants+(durable&&!closed?1:0))
  assert.equal(replay.partyRecords,durable&&!closed?1:0)
}

test("a stale browser reports one mismatch and leaves the first seat free",async t=>{
  const {ready,html,clients}=await arena(t,"duel",false)
  const changed=html.replace(ready.contractId,"0".repeat(32))
  assert.notEqual(changed,html)
  const stale=client(ready.client,changed)
  clients.push(stale)
  await waitFor(()=>stale.element("status").textContent.includes("Incompatible game version"))
  assert.equal(stale.run("ready"),false)
  assert.equal(stale.run("socket.onclose"),null)
  assert.equal(stale.run("ticket"),null)
  const current=client(ready.client,html)
  clients.push(current)
  await waitFor(()=>current.run("ready"))
  assert.equal(current.run("seat"),0)
})

test("reload after a lost Welcome recovers one shared-key seat, then rotates on resume", async t=>{
  const {ready,html,clients}=await arena(t,"duel")
  const open=saved=>{
    const c=client(ready.client,html,saved)
    clients.push(c)
    return c
  }
  const loseWelcome=async saved=>{
    const c=open(saved)
    // Stop just before the browser processes the successful Welcome.
    c.run(`socket.onmessage=e=>{
      if (new Uint8Array(e.data)[0]!==2) throw Error("Expected Welcome")
      globalThis.interrupted=true
      socket.onclose=null
      socket.close()
    }`)
    await waitFor(()=>c.run("globalThis.interrupted"))
    const pending=structuredClone(c.run("history.state"))
    assert.equal(pending.attempt.length,16)
    assert.ok(pending.attempt.some(x=>x!==0))
    c.close()
    return pending
  }
  const initial=await loseWelcome(null)
  assert.equal(initial.ticket,null)
  const live=open(initial)
  await waitFor(()=>live.run("ready"))
  assert.equal(live.run("seat"),0)
  const previous=structuredClone(live.run("history.state"))
  assert.equal(previous.attempt,null)
  assert.equal(previous.ticket.length,17)
  live.close()
  const resume=await loseWelcome(previous)
  assert.deepEqual(resume.ticket,previous.ticket)
  assert.notDeepEqual(resume.attempt,initial.attempt)
  const recovered=open(resume)
  await waitFor(()=>recovered.run("ready"))
  assert.equal(recovered.run("seat"),0)
  assert.notDeepEqual(Array.from(recovered.run("ticket")),previous.ticket)
  for(const stale of [initial,resume]){
    const abandoned=open(stale)
    await waitFor(()=>abandoned.element("status").textContent.includes("Invalid or expired ticket"))
    assert.equal(abandoned.run("socket.onclose"),null)
  }
  const next=open(null)
  await waitFor(()=>next.run("ready"))
  assert.equal(next.run("seat"),1)
  const tick=recovered.run("revisionSeen")
  await waitFor(()=>recovered.run("revisionSeen")>tick+3)
})

test("a silent handshake retries the same bytes and persists a rotated ticket before confirmation",()=>{
  const callbacks=new Map(),sockets=[],sent=[]
  let serial=0
  const context=vm.createContext({
    protocol:1,crypto,ROBIO_CONTRACT_ID:"e".repeat(32),
    location:new URL("https://localhost:4000/#join:"+"a".repeat(32)),
    history:{replaceState(state){this.state=state}},
    document:{querySelector(){return {}}},
    WebSocket:class {
      constructor(){sockets.push(this)}
      send(data){
        if(data[0]===12) {
          assert.equal(context.history.state.attempt,null)
          assert.deepEqual(Array.from(context.history.state.ticket).slice(1),Array.from(data).slice(1))
        }
        sent.push(Array.from(data))
      }
      close(){this.closed=true}
    },
    setTimeout(fn,ms){callbacks.set(++serial,{fn,ms});return serial},
    clearTimeout(id){callbacks.delete(id)},
    draw(){}
  })
  const fire=()=>{
    const [id,{fn,ms}]=callbacks.entries().next().value
    callbacks.delete(id)
    fn()
    return ms
  }
  vm.runInContext(readFileSync("examples/client.js","utf8"),context)
  sockets[0].onopen()
  assert.equal(fire(),8000)
  assert.ok(sockets[0].closed && !sockets[0].onmessage)
  assert.ok(fire()<1000)
  sockets[1].onopen()
  assert.deepEqual(sent[0],sent[1])
  assert.equal(sent[1].length,51)
  const welcome=Uint8Array.of(2,1,0,2,0,...Array(16).fill(14),7,...Array(16).fill(0xee))
  sockets[1].onmessage({data:welcome.buffer})
  assert.deepEqual(sent[2],[12,...Array(16).fill(14)])
  // The server never received the confirmation. The new ticket now works.
  sockets[1].onclose()
  fire()
  sockets[2].onopen()
  assert.equal(sent[3].length,68)
  assert.notDeepEqual(sent[3].slice(35,51),sent[1].slice(35,51))
  assert.deepEqual(sent[3].slice(51),[0,...Array(16).fill(14)])
  welcome.fill(15,5,21)
  sockets[2].onmessage({data:welcome.buffer})
  sockets[2].onmessage({data:Uint8Array.of(3,0,0,0,0,0,0,0,0,1).buffer})
  assert.equal(callbacks.size,0)
})

test("a stalled v2 timeline resumes once with the latest ticket and discards the old baseline",()=>{
  const sockets=[],timers=new Map(),frames=[]
  let now=0,id=0
  const context=vm.createContext({
    protocol:2,crypto,ROBIO_CONTRACT_ID:"e".repeat(32),
    location:new URL("https://localhost:4000/#join:"+"a".repeat(32)),
    history:{replaceState(value){this.state=value}},
    document:{querySelector(){return {}}},
    performance:{now(){return now}},
    setTimeout(fn,ms){timers.set(++id,{fn,at:now+ms}); return id},
    clearTimeout(k){timers.delete(k)},
    WebSocket:class {
      static OPEN=1
      constructor(){sockets.push(this); this.readyState=1; this.bufferedAmount=0}
      send(bytes){this.last=Array.from(bytes)}
      close(){this.closed=true}
    },
    draw(view,tick,ack,first){frames.push([view[0],tick,ack,first])}
  })
  function advance(to) {
    assert.equal(timers.size,1)
    const [k,{fn,at}]=timers.entries().next().value
    assert.equal(at,to)
    timers.delete(k)
    now=to
    fn()
  }
  const emit=(s,...data)=>s.onmessage({data:Uint8Array.from(data).buffer})
  const welcome=(s,k)=>emit(s,2,2,0,2,30,...Array(16).fill(k),...Array(10).fill(0),7,...Array(16).fill(0xee))
  vm.runInContext(readFileSync("examples/client.js","utf8"),context)
  const first=sockets[0]
  first.onopen()
  welcome(first,15)
  now=900
  emit(first,3,10,0,0,0,0,0,0,0,1)
  now=7500
  emit(first,9,11,0,0,0,0,0,0,0)
  advance(8000)
  assert.ok(!first.closed)
  now=14500
  emit(first,9,11,0,0,0,0,0,0,0)
  advance(15500)
  assert.ok(first.closed && !first.onmessage && !first.onclose)
  assert.equal(vm.runInContext("ready",context),false)
  advance(timers.values().next().value.at)
  const next=sockets[1]
  next.onopen()
  assert.deepEqual(next.last.slice(51),[0,...Array(16).fill(15)])
  welcome(next,16)
  emit(next,3,24,0,0,0,2,0,0,0,9)
  assert.deepEqual(frames.at(-1),[9,24,2,true])
  assert.equal(vm.runInContext("sequence",context),2)
  const resumed=now
  now+=500
  assert.equal(vm.runInContext("send([1])",context),3)
  now+=7000
  emit(next,9,35,0,0,0,2,0,0,0)
  advance(resumed+8000)
  assert.ok(!next.closed)
  // New ticks during a one-way uplink outage cannot hide the missing ACK.
  advance(resumed+8500)
  assert.ok(next.closed && !next.onmessage && !next.onclose)
  assert.equal(timers.size,1)
})

test("v1 watches unacknowledged actions without timing out quiet turns or replaying a move",()=>{
  let now=0,serial=0
  const sockets=[],timers=new Map(),messages=[]
  const context=vm.createContext({
    protocol:1,crypto,ROBIO_CONTRACT_ID:"d".repeat(32),
    location:new URL("https://localhost:4000/#join:"+"a".repeat(32)),
    history:{replaceState(value){this.state=value}},
    document:{querySelector(){return {}}},performance:{now(){return now}},
    setTimeout(fn,ms){timers.set(++serial,{fn,at:now+ms}); return serial},
    clearTimeout(k){timers.delete(k)},
    WebSocket:class {
      static OPEN=1
      constructor(){sockets.push(this); this.readyState=1; this.bufferedAmount=0}
      send(bytes){messages.push(Array.from(bytes))}
      close(){this.closed=true}
    },draw(){}
  })
  const run=code=>vm.runInContext(code,context)
  function advance(to){
    assert.equal(timers.size,1)
    const [key,{fn,at}]=timers.entries().next().value
    assert.equal(at,to)
    timers.delete(key)
    now=to
    fn()
  }
  const emit=(s,...data)=>s.onmessage({data:Uint8Array.from(data).buffer})
  const view=(tick,ack)=>emit(sockets.at(-1),3,tick,0,0,0,ack,0,0,0,1)
  function start(key,ack){
    const s=sockets.at(-1)
    s.onopen()
    emit(s,2,1,0,2,0,...Array(16).fill(key),7,...Array(16).fill(0xdd))
    view(1,ack)
    assert.equal(timers.size,0)
  }
  run(readFileSync("examples/client.js","utf8"))
  start(8,0)
  now=60000
  assert.equal(run("send([1,4])"),1)
  now+=1000
  view(2,1)
  assert.equal(timers.size,0)
  now=90000
  assert.equal(run("send([2,3])"),2)
  now+=1000
  assert.equal(run("send([3,2])"),3)
  now+=2000
  view(3,2)
  advance(98000)
  assert.ok(!sockets[0].closed)
  now=100000
  view(4,2)
  advance(101000)
  assert.ok(sockets[0].closed && !sockets[0].onmessage)
  assert.equal(run("ready"),false)
  advance(timers.values().next().value.at)
  start(9,2)
  assert.deepEqual(messages.at(-2).slice(51),[0,...Array(16).fill(8)])
  assert.equal(messages.filter(m=>m[0]===5).length,3)
  assert.equal(run("sequence"),2)
  assert.equal(run("send([4,8])"),3)
  view(5,3)
  assert.equal(timers.size,0)
  const socket=sockets.at(-1)
  assert.equal(run("send([1,1])"),4)
  emit(socket,16,2,...Array(16).fill(13))
  assert.deepEqual(messages.at(-1),[17,2,...Array(16).fill(13)])
  assert.equal(run("ready"),false)
  assert.equal(run("send([1,2])"),undefined)
  assert.equal(timers.size,1)
  view(0,0)
  assert.equal(timers.size,0)
  assert.equal(run("ready"),true)
  assert.equal(run("send([1,2])"),1)
  emit(socket,16,3,...Array(16).fill(14))
  view(2,1)
  assert.ok(socket.closed)
  assert.equal(run("ready"),false)
})

test("an empty history, malformed group or wrong contract never initiates a socket",async()=>{
  for(const fragment of ["", "#drop-in=bad","#drop-in="+"a".repeat(32)+"."+"b".repeat(32)]){
    const label={}
    const context=vm.createContext({
      protocol:1, location:new URL("https://localhost/"+fragment), history:{state:null},
      document:{querySelector(){return label}}, ROBIO_CONTRACT_ID:"c".repeat(32),
      WebSocket:class {constructor(){throw Error("unexpected connection")}}
    })
    vm.runInContext(readFileSync("examples/client.js","utf8"),context)
    assert.match(label.textContent,fragment ? /^Invalid group/ : /^Open the full link/)
  }
})

test("a negotiated final receipt cancels speculation only at the last committed snapshot",()=>{
  for(const scenario of ["valid","legacy","short","future","unearned","early","after"]){
    let socket
    const flags=scenario==="legacy"?7:15
    const frames=[]
    const context=vm.createContext({
      protocol:2,crypto,ROBIO_CONTRACT_ID:"e".repeat(32),ROBIO_FLAGS:flags,
      location:new URL("https://localhost:4000/#join:"+"a".repeat(32)),
      history:{replaceState(value){this.state=value}},
      document:{querySelector(){return {}}},performance:{now(){return 0}},
      setTimeout(){return 1},clearTimeout(){},
      WebSocket:class {
        static OPEN=1
        constructor(){socket=this; this.readyState=1; this.bufferedAmount=0}
        send(bytes){this.last=Array.from(bytes)}
        close(){this.closed=true}
      },draw(view,tick,ack,first){frames.push([view[0],tick,ack,first])}
    })
    const run=code=>vm.runInContext(code,context)
    const emit=(...data)=>socket.onmessage({data:Uint8Array.from(data).buffer})
    run(readFileSync("examples/client.js","utf8"))
    socket.onopen()
    assert.equal(socket.last[18],flags)
    emit(2,2,0,2,30,...Array(16).fill(15),...Array(10).fill(0),flags,...Array(16).fill(0xee))
    if(scenario!=="early"){
      emit(3,10,0,0,0,0,0,0,0,1)
      assert.equal(run("send([1])"),1)
      assert.equal(run("send([2])"),2)
      emit(3,11,0,0,0,1,0,0,0,2)
    }
    const notice=[18,11,0,0,0,1,0,0,0]
    if(scenario==="short")notice.pop()
    if(scenario==="future")notice[1]++
    if(scenario==="unearned")notice[5]++
    emit(...notice)
    if(scenario==="after")emit(3,12,0,0,0,2,0,0,0,3)
    if(scenario!=="valid"){
      assert.ok(socket.closed,scenario)
      continue
    }
    assert.ok(!socket.closed && run("ready && matchFinished && sequence===1 && confirmed===1"))
    assert.deepEqual(frames.at(-1),[2,11,1,true])
    assert.equal(run("send([3])"),undefined)
    const count=frames.length
    emit(...notice)
    assert.equal(frames.length,count)
    emit(16,2,...Array(16).fill(1))
    assert.equal(socket.last[0],17)
    assert.ok(run("!ready && !matchFinished"))
    emit(3,0,0,0,0,0,0,0,0,0)
    assert.equal(run("send([1])"),1)
  }
})

test("masked snapshots preserve bit order and reject malformed patches before drawing",()=>{
  function receiver(){
    let socket
    const views=[]
    const context=vm.createContext({
      protocol:2,crypto,ROBIO_CONTRACT_ID:"e".repeat(32),performance,
      location:new URL("https://localhost:4000/#join:"+"a".repeat(32)),
      history:{replaceState(value){this.state=value}},
      document:{querySelector(){return {}}},
      setTimeout(){return 1},clearTimeout(){},
      WebSocket:class {
        constructor(){socket=this}
        send(){}
        close(){this.closed=true}
      },
      draw(view){views.push(Array.from(view))}
    })
    vm.runInContext(readFileSync("examples/client.js","utf8"),context)
    const emit=(...bytes)=>socket.onmessage({data:Uint8Array.from(bytes).buffer})
    socket.onopen()
    emit(2,2,0,2,30,...Array(16).fill(15),...Array(10).fill(0),7,...Array(16).fill(0xee))
    emit(3,1,0,0,0,0,0,0,0,...Array(17).fill(0))
    return {socket,views,patch:(...body)=>emit(4,2,0,0,0,0,0,0,0,...body)}
  }
  const player=receiver()
  player.patch(0x81,0,1,33,44,55)
  assert.deepEqual(player.views[1],[33,...Array(6).fill(0),44,...Array(8).fill(0),55])
  assert.ok(!player.socket.closed)
  for(const bad of [[0,0],[0,0,2,1],[1,0,0],[0,0,0,1]]){
    const p=receiver()
    p.patch(...bad)
    assert.ok(p.socket.closed)
    assert.equal(p.views.length,1)
  }
})
