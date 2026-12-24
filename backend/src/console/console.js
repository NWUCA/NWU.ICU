'use strict'

const expectedUser = document.body.dataset.userId
let checkingAccount = false
async function checkAccount() {
  if (document.hidden || checkingAccount) return
  checkingAccount = true
  try {
    const response = await fetch('/api/user/profile/', {
      credentials: 'same-origin', headers: { 'X-Expected-User': expectedUser },
      signal: AbortSignal.timeout(15000),
    })
    if (response.status === 409 || response.status === 401) location.replace('/admin/')
  } catch {
    // Keep edits on transient network failures. Each write checks again.
  } finally {
    checkingAccount = false
  }
}
window.addEventListener('focus', checkAccount)
document.addEventListener('visibilitychange', checkAccount)

document.querySelectorAll('form[data-command]').forEach(form => {
  form.addEventListener('submit', async event => {
    event.preventDefault()
    const button = event.submitter
    if (!button || button.disabled) return
    if (button.dataset.confirm && !window.confirm(button.dataset.confirm)) return
    const alert = document.getElementById('error')
    alert.hidden = true
    const buttons = form.querySelectorAll('button')
    const payload = Object.fromEntries(new FormData(form))
    form.querySelectorAll('input[type="checkbox"]').forEach(box => { payload[box.name] = box.checked })
    payload.action = button.value
    buttons.forEach(control => { control.disabled = true })
    try {
      if (form.hasAttribute('data-batch')) {
        const selected = [...document.querySelectorAll('input[data-id]:checked')]
        if (!selected.length) throw new Error('请先选择要处理的记录。')
        payload.batch = selected.map(({ dataset }) => ({
          id: Number(dataset.id), version: dataset.version, revision: Number(dataset.revision)
        }))
      }
      const token = document.cookie.split('; ').find(c => c.startsWith('csrftoken='))?.slice('csrftoken='.length)
      if (!token) throw new Error('请允许本站 Cookie，刷新后重试。')
      const response = await fetch(form.action, {
        method: 'POST', credentials: 'same-origin', mode: 'same-origin', redirect: 'error',
        headers: {
          'Content-Type': 'application/json', 'X-CSRFToken': token,
          'X-Expected-User': expectedUser,
        },
        body: JSON.stringify(payload)
      })
      const data = await response.json()
      if (!response.ok) throw new Error(data.errors?.[0]?.err_msg || data.detail || '保存失败，请刷新后重试。')
      const target = data.contents?.redirect
      location.assign(typeof target === 'string' && target.startsWith('/admin/') ? target : '/')
    } catch (error) {
      alert.textContent = error.message || '网络异常，请刷新后核对结果。'
      alert.hidden = false
      alert.scrollIntoView({ block: 'center' })
      buttons.forEach(control => { control.disabled = false })
    }
  })
})
