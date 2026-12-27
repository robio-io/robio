// SPDX-License-Identifier: MPL-2.0
// Run node tests/playback.mjs from the repository root. Synthetic ordered deliveries, no sockets.
import assert from "node:assert/strict"
import {readFileSync} from "node:fs"
import vm from "node:vm"

const History = vm.runInNewContext(readFileSync("examples/duel/sync.js","utf8")+"\nRemoteHistory")
const tickMs = 1000/30
const base = Math.ceil(tickMs)
const percentile = values => [...values].sort((a,b)=>a-b)[Math.ceil(values.length*.95)-1]

// Trial policy only. Track how much delay would have kept the previous pose available and change playback delay gradually.
function tune(history, gaps, needed) {
  gaps.push(Math.min(100,needed))
  if (gaps.length > 60) gaps.shift()
  const goal = Math.max(base,percentile(gaps))/tickMs
  history.delay += Math.max(-.03,Math.min(.06,goal-history.delay))
}

function run(profile, policy, fps, phase) {
  const history = new History(30,policy==="fixed67" ? 67 : base)
  const gaps = [], ages = []
  let tick=0, lastArrival=0, previous=-1, uneven=0, repeats=0, streak=0, longest=0
  // 5 s clean warmup, 30 s measured play, 5 s clean recovery.
  for (let frame=0;frame<40*fps;frame++) {
    const now=(frame+phase)*1000/fps
    while (true) {
      const time=tick*tickMs
      const delay=time>=5000 && time<35000 ? profile(tick) : 0
      const arrival=Math.max(lastArrival,time+40+delay)
      if (arrival>now+1e-7) break
      // Solve target = last received tick using the clock before this delivery.
      const needed=tick ? arrival+(history.offset-(tick-1))*tickMs : 0
      history.push(tick,{x:tick,y:0,heading:0,hp:100,life:1},arrival)
      if (policy==="adaptive" && tick) tune(history,gaps,needed)
      tick++
      lastArrival=arrival
    }
    if (!tick) continue
    const sample=history.sample(now)
    const shown=sample.left+sample.span*sample.fraction/256
    assert.equal(shown,sample.pose.x)
    assert(shown>=previous && shown<=tick-1)
    if (frame>=5*fps && frame<35*fps) {
      // Constant velocity. Count steps outside 50–150% of ideal frame travel.
      if (Math.abs((shown-previous)*tickMs*fps/1000-1)>.5) uneven++
      ages.push(now-shown*tickMs)
      streak=shown===previous ? streak+1 : 0
      if (streak) repeats++
      longest=Math.max(longest,streak)
    }
    previous=shown
  }
  return {uneven,repeats,frames:ages.length,longestMs:longest*1000/fps,
    p95AgeMs:percentile(ages),endBufferMs:history.delay*tickMs}
}

const profiles={
  clean:()=>0,
  jitter:i=>[0,12,4,22,2,8,0,17,5,9][i%10],
  batched:i=>i%2===0 ? tickMs : 0,
  stall:i=>i%60===0 ? 120 : 0
}
for (const fps of [60,90,144]) {
  const rows=[]
  for (const [name,profile] of Object.entries(profiles)) {
    for (const policy of ["fixed34","fixed67","adaptive"]) {
      const runs=Array.from({length:16},(_,i)=>run(profile,policy,fps,i/16))
      const mean=key=>Math.round(runs.reduce((sum,r)=>sum+r[key],0)/runs.length)
      rows.push({name,policy,...Object.fromEntries(Object.keys(runs[0]).map(k=>[k,mean(k)]))})
    }
  }
  console.log(fps+" fps, means over 16 render phases, 40 ms base downlink")
  console.table(rows)
}
