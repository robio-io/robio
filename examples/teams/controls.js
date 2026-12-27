// Convert a drag or relative mouse motion to the same turn bits as the keyboard.
// Bound queued motion so a pause cannot cause a long spin after resume.
const arenaControls = (() => {
  const css = document.createElement('style')
  css.textContent = `
  #playfield {position:relative;touch-action:none;user-select:none}
  #playfield canvas {cursor:crosshair}
  #playfield button {font:700 14px system-ui;color:white;background:#132638b8;border:1px solid #ffffff70;border-radius:50%;touch-action:none;position:absolute}
  #stick,#trigger {display:none;bottom:7%;width:clamp(56px,18%,98px);aspect-ratio:1}
  #stick {left:5%} #trigger {right:5%;background:#a23a25bd!important}
  #trigger.pressed {background:#fc713f!important}
  #stick i {position:absolute;inset:30%;background:#ddfaffbb;border-radius:50%;pointer-events:none}
  #playfield.tactile #stick,#playfield.tactile #trigger {display:block}
  #playfield #expand {right:2%;top:3%;font-size:20px;width:36px;height:36px}
  #playfield:fullscreen {display:grid;place-items:center;background:#0c131d}
  #playfield:fullscreen canvas {max-height:100%;object-fit:contain}
  #stats {overflow-wrap:anywhere}
  @media (pointer:coarse) and (orientation:landscape) and (max-height:560px){
    body {margin:0 auto;padding:0} #playfield canvas {height:calc(100dvh - 74px);object-fit:contain}
    header h1,footer,#stats {display:none} header,nav,section {font-size:12px;gap:4px;padding:3px 8px;flex-wrap:nowrap}
    header {height:28px} #robio-invite {padding:4px 8px!important;font-size:12px!important}
  }`
  document.head.append(css)
  const field = document.createElement('div')
  field.id = 'playfield'
  canvas.replaceWith(field)
  field.append(canvas)
  field.insertAdjacentHTML('beforeend','<button id="stick" aria-label="Move"><i></i></button><button id="trigger">FIRE</button><button id="expand" aria-label="Toggle fullscreen">⛶</button>')
  const stick = element('stick'), trigger = element('trigger'), expand = element('expand')
  const legend = document.querySelector('footer span')
  const touchMode = active => {
    field.classList.toggle('tactile',active)
    legend.textContent = active ? 'Left stick to move · Drag to turn · Hold FIRE to shoot' :
      'WASD move · Click to aim · Mouse or arrows to turn · Click or Space to fire · Esc to unlock'
  }
  touchMode(matchMedia('(any-pointer: coarse)').matches)
  expand.hidden = !document.fullscreenEnabled
  expand.onclick = () => (document.fullscreenElement ? document.exitFullscreen() : field.requestFullscreen()).catch(()=>{})
  let motion=0, moveBits=0, firing=false, aim=null, walking=null, shooting=null, x=0
  const turn = delta => { motion=Math.max(-120,Math.min(120,motion+delta)) }
  const release = () => {
    motion=moveBits=0
    firing=false
    aim=walking=shooting=null
    stick.firstChild.style.transform=''
    trigger.classList.remove('pressed')
  }
  addEventListener('blur',release)
  document.addEventListener('visibilitychange',release)
  document.addEventListener('pointerlockchange',release)
  document.addEventListener('mousemove',e=>{if(document.pointerLockElement===canvas)turn(e.movementX)})
  addEventListener('mouseup',()=>{firing=false})
  function steer(e) {
    const box=stick.getBoundingClientRect(), r=box.width/2
    const dx=(e.clientX-box.left)/r-1, dy=(e.clientY-box.top)/r-1
    const scale=130/Math.max(1,Math.hypot(dx,dy))
    stick.firstChild.style.transform='translate('+dx*scale+'%,'+dy*scale+'%)'
    moveBits=(dy<-.24?1:dy>.24?2:0)|(dx<-.24?32:dx>.24?64:0)
  }
  field.onpointerdown=e=>{
    if(e.target===expand)return
    if(e.pointerType==='mouse'){
      touchMode(false)
      if(e.button!==0)return
      if(document.pointerLockElement===canvas)firing=true
      else if(canvas.requestPointerLock)canvas.requestPointerLock()?.catch(()=>{})
      return
    }
    touchMode(true)
    if(e.target===stick){walking=e.pointerId;steer(e)}
    else if(e.target===trigger){shooting=e.pointerId;trigger.classList.add('pressed')}
    else {aim=e.pointerId;x=e.clientX}
    field.setPointerCapture(e.pointerId)
  }
  field.onpointermove=e=>{
    if(e.pointerId===walking)steer(e)
    if(e.pointerId===aim){turn(2*(e.clientX-x));x=e.clientX}
  }
  field.onlostpointercapture=field.onpointerup=field.onpointercancel=e=>{
    if(e.pointerId===walking){moveBits=0;walking=null;stick.firstChild.style.transform=''}
    if(e.pointerId===shooting){shooting=null;trigger.classList.remove('pressed')}
    if(e.pointerId===aim)aim=null
  }
  return bits=>{
    const step=360/settings.hz
    if(Math.abs(motion)>=step/2){
      bits=(bits&~12)|(motion>0?8:4)
      motion-=Math.sign(motion)*step
    }
    return bits|moveBits|(firing||shooting!==null?16:0)
  }
})()
