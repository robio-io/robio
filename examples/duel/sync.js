// Client state is separate from the transport's confirmed delta baseline.
function decodePlayer(bytes, id, count=2) {
  const v = new DataView(bytes.buffer, bytes.byteOffset, bytes.byteLength)
  const k = id * 10, word = i => v.getUint16(k+i, true)
  return {x:word(0), y:word(2), heading:word(4), hp:v.getUint8(k+6),
          score:word(7), cd:v.getUint8(k+9), life:v.getUint16(10*count+2*id,true)}
}

// Same fixed-step rule and tie rounding as game.py. Never predict HP or score.
function move(p, keys, hz=30) {
  if (!p.hp) return
  const bit = n => (keys >> n) & 1
  p.heading = (p.heading + 90/hz*(bit(3)-bit(2)) + 360) % 360
  const angle = p.heading*Math.PI/180, dx = Math.cos(angle), dy = Math.sin(angle)
  const forward = bit(0)-bit(1), side = bit(6)-bit(5)
  const speed = 8/Math.max(1,Math.hypot(forward,side))
  const bound = value => Math.max(30,Math.min(970,value))
  p.x = bound(p.x + Math.round(speed*(forward*dx-side*dy))*30/hz)
  p.y = bound(p.y + Math.round(speed*(forward*dy+side*dx))*30/hz)
}

class Prediction {
  constructor(advance=move) {
    this.advance = advance
    this.pending = []
    this.enabled = true
    this.corrections = this.replayed = this.ack = 0
  }
  submit(seq, keys) {
    this.pending.push({seq,keys})
    if (this.enabled) this.advance(this.player,keys)
  }
  confirm(pose, ack) {
    const before = this.player
    const reset = !before || before.life !== pose.life || !pose.hp || !before.hp
    if (reset) this.pending.length = 0
    else {
      let count = 0
      while (count < this.pending.length && this.pending[count].seq <= ack) count++
      if (count) this.pending.splice(0,count)
    }
    this.ack = ack
    this.confirmed = pose
    this.rebuild()
    if (!reset && this.enabled && (before.x !== this.player.x || before.y !== this.player.y ||
        before.heading !== this.player.heading)) this.corrections++
  }
  rebuild() {
    this.player = {...this.confirmed}
    if (this.enabled) {
      for (const input of this.pending) this.advance(this.player,input.keys)
      this.replayed += this.pending.length
    }
  }
}

class RemoteHistory {
  constructor(hz, bufferMs, blend=blendPose) {
    this.blend = blend
    this.rate = hz/1000
    this.delay = bufferMs*this.rate
    this.enabled = bufferMs > 0
    this.samples = []
    this.cursor = 0
    this.blends = this.holds = 0
  }
  push(tick, pose, now) {
    const list = this.samples
    if (list.length && tick <= list.at(-1).tick) return
    // Follow the arrival clock gradually. A burst of updates cannot make
    // playback go backwards or advance it past the last confirmed pose.
    const offset = tick-now*this.rate
    if (!list.length || tick-list.at(-1).tick > 120) {
      this.offset = offset
      this.cursor = tick
      list.length = 0
    } else this.offset += (offset-this.offset)*0.1
    list.push({tick,pose})
    if (list.length > 128) list.shift()
  }
  sample(now) {
    const list = this.samples, latest = list.at(-1)
    const target = this.enabled ? now*this.rate + this.offset - this.delay : latest.tick
    this.cursor = Math.max(this.cursor, list[0].tick, Math.min(target,latest.tick))
    while (list.length > 1 && list[1].tick <= this.cursor) list.shift()
    const a = list[0], b = list[1]
    if (this.enabled && target > latest.tick) this.holds++
    const held = {pose:a.pose, left:a.tick, span:0, fraction:0}
    if (!b) return held
    const span = b.tick-a.tick
    const fraction = Math.floor((this.cursor-a.tick)*256/span)
    if (fraction <= 0) return held
    const pose = this.blend(a.pose,b.pose,fraction/256)
    if (!pose) return held
    this.blends++
    return {pose,left:a.tick,span,fraction}
  }
}

function blendPose(a,b,t) {
  if (a.life !== b.life || !a.hp || !b.hp) return null
  const pose = {...a}
  pose.x += (b.x-pose.x)*t
  pose.y += (b.y-pose.y)*t
  pose.heading = (pose.heading + ((b.heading-pose.heading+540)%360-180)*t+360)%360
  return pose
}
