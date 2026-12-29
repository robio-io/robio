// Only a group invitation can be shared. Never copy a seat or a local development ticket.
if (typeof lanInvite === "string" || (hosted && /^#drop-in=[a-f0-9]{32}\.[a-f0-9]{32}$/.test(groupLink))) {
  const lan = typeof lanInvite === "string"
  const invitation = lan ? lanInvite : location.origin + location.pathname + groupLink
  const showInvite = document.createElement('button')
  showInvite.textContent = 'Invite friends'
  showInvite.id = 'robio-invite'
  const box = document.createElement('dialog')
  box.innerHTML = '<strong>Join this match</strong><p>Share privately. This link expires when the room stops.</p><canvas aria-label="Private match QR code"></canvas><input readonly aria-label="Match link"><button type="button">Copy link</button> <button type="button">Close</button>'
  if (lan) {
    box.querySelector("strong").textContent = "Join on the same Wi-Fi"
    box.querySelector("p").textContent = "Scan or open this link in a browser. No installation or account. New joins close after 15 minutes. Use trusted Wi-Fi only. Traffic is unencrypted."
  }
  const [copy, close] = box.querySelectorAll('button')
  const field = box.querySelector('input')
  field.value = invitation
  const style = document.createElement('style')
  box.id = 'robio-sharing'
  style.textContent = `#robio-invite,#robio-sharing button{width:auto;height:auto;aspect-ratio:auto;box-shadow:none;font:600 14px system-ui;color:#0d2230;background:#9df2cd;border:0;border-radius:10px;padding:10px 14px;cursor:pointer}
  #robio-sharing{font:16px system-ui;color:#e8f4ff;background:#111d28;border:1px solid #405469;border-radius:18px;text-align:center;padding:20px;width:min(340px,90vw);max-height:90dvh;overflow:auto}
  #robio-sharing::backdrop{background:#030911cc}#robio-sharing canvas{display:block;position:static;width:min(220px,50vh,100%);height:auto;margin:auto}
  #robio-sharing input{width:100%;padding:8px;margin:12px 0}`
  document.head.append(style)
  const parent = document.querySelector('header') || document.body
  parent.append(showInvite)
  document.body.append(box)
  showInvite.onclick = () => {
    document.exitPointerLock?.()
    robioQr(box.querySelector('canvas'),invitation)
    copy.textContent='Copy link'
    box.showModal()
  }
  copy.onclick = async () => {
    try { await navigator.clipboard.writeText(invitation); copy.textContent='Copied' }
    catch { field.select(); copy.textContent='Copy selected text' }
  }
  close.onclick = () => box.close()
}
