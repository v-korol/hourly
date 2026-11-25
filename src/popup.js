const { invoke } = window.__TAURI__.core
const { listen } = window.__TAURI__.event

// The minimum comes from the settings (50 unless the user changed it) and is
// refreshed together with the rest of the context.
let minLength = 50

// Characters as a person counts them: an emoji is one, not two.
const lengthOf = (text) => Array.from(text.trim()).length

const windowEl = document.querySelector('.window')
const textarea = document.getElementById('note')
const saveButton = document.getElementById('save')
const skipButton = document.getElementById('skip')
const counter = document.getElementById('counter')
const actionsEl = document.getElementById('actions')
const composerFooter = document.getElementById('composerFooter')
const bottomEl = document.getElementById('bottom')

const summaryEl = document.getElementById('summary')
const summaryScoreEl = document.getElementById('summaryScore')
const summaryBarEl = document.getElementById('summaryBar')
const summaryTextEl = document.getElementById('summaryText')
const pastEl = document.getElementById('past')
const pastLabelEl = document.getElementById('pastLabel')
const pastRowsEl = document.getElementById('pastRows')
const nextEl = document.getElementById('next')
const lagEl = document.getElementById('lag')
const pickedEl = document.getElementById('picked')
const moreEl = document.getElementById('more')

const MAX_PICKS = 3

function pad(n) {
  return String(n).padStart(2, '0')
}

// ---------------------------------------------------------------------------
// The entry itself: placeholder, counter, Save.

let contextPlaceholder = ''

function applyPlaceholder() {
  textarea.placeholder = hasPast()
    ? 'Що ще було? Відмітки вище теж підуть у запис'
    : contextPlaceholder
}

function updateContext() {
  invoke('get_context').then(({ lastEntryAt, lastEntryText, canSkip, minLength: min }) => {
    minLength = min
    // canSkip is calculated from today's date in the backend, so a popup that
    // stayed open overnight gets its "Skip" button back by itself.
    skipButton.hidden = !canSkip

    if (!lastEntryAt) {
      contextPlaceholder = 'First entry'
    } else {
      const d = new Date(lastEntryAt)
      const now = new Date()
      const sameDay =
        d.getFullYear() === now.getFullYear() &&
        d.getMonth() === now.getMonth() &&
        d.getDate() === now.getDate()
      const time = `${pad(d.getHours())}:${pad(d.getMinutes())}`
      // The date is only shown for an entry from an earlier day.
      const when = sameDay ? time : `${pad(d.getDate())}.${pad(d.getMonth() + 1)} ${time}`
      const head = `Last entry: ${when}`
      contextPlaceholder = lastEntryText ? `${head}\n${lastEntryText}` : head
    }
    applyPlaceholder()
    updateState()
  })
}

// Reporting on at least one promised task is an entry in itself, so the
// minimum length only applies when nothing was reported.
function updateState() {
  const length = lengthOf(textarea.value)
  const reported = outcomes.size > 0
  const ready = reported || (length > 0 && length >= minLength)
  saveButton.disabled = !ready
  counter.textContent = reported || minLength === 0 ? `${length}` : `${length} / ${minLength}`
  counter.classList.remove('error')
  counter.classList.toggle('ready', ready)
}

function showError(message) {
  counter.textContent = String(message)
  counter.classList.remove('ready')
  counter.classList.add('error')
}

function submit() {
  if (saveButton.disabled) return
  const text = textarea.value.trim()
  const currentIds = state && state.current ? state.current.taskIds : []
  const reported = [...outcomes]
    .filter(([taskId]) => currentIds.includes(taskId))
    .map(([taskId, outcome]) => ({ taskId, outcome }))
  saveButton.disabled = true
  invoke('submit_checkin', { text, outcomes: reported, next: picked }).catch((error) => {
    showError(error)
    saveButton.disabled = false
  })
}

// ---------------------------------------------------------------------------
// The day plan: last hour's report and next hour's pick.

let state = null
let initialized = false
const outcomes = new Map()
let picked = []
let searching = false
let focusSearch = false
let query = ''

function task(id) {
  return state.plan.tasks.find((t) => t.id === id)
}

function titleOf(t) {
  return t.title && t.title.trim() ? t.title : t.text
}

function recommendation(id) {
  return (state.plan.recommendations || []).find((r) => r.taskId === id)
}

function hasPast() {
  return !!(state && state.current && state.current.taskIds.some((id) => task(id)))
}

function minutesOf(t) {
  const reco = recommendation(t.id)
  return t.suggestedMinutes || (reco && reco.suggestedMinutes) || 25
}

function el(tag, className, text) {
  const node = document.createElement(tag)
  if (className) node.className = className
  if (text !== undefined) node.textContent = text
  return node
}

function titleEl(t) {
  const node = el('span', 'title', titleOf(t))
  node.title = t.text
  return node
}

function kindEl(t) {
  return t.kind === 'away' ? el('span', 'kind away', `🚶 ${minutesOf(t)} хв`) : el('span', 'kind', '💻')
}

function postponedEl(t) {
  return t.postponed > 0 ? el('span', 'postponed', `↻${t.postponed}`) : null
}

function setState(next) {
  state = next
  if (!initialized) {
    initialized = true
    if (state.current) {
      for (const id of state.current.taskIds) {
        const t = task(id)
        if (t && t.status === 'done') outcomes.set(id, 'done')
      }
    }
    if (state.primary && task(state.primary.taskId)) picked = [state.primary.taskId]
  }
  picked = picked.filter((id) => task(id))
  render()
}

function render() {
  renderSummary()
  renderPast()
  renderNext()
  applyPlaceholder()
  updateState()
  fitWindow()
}

function renderSummary() {
  const s = state.summary
  summaryEl.hidden = !s
  if (!s) return
  summaryScoreEl.textContent = `${s.kept} / ${s.total}`
  summaryBarEl.style.width = `${s.total ? (s.kept / s.total) * 100 : 0}%`
  const parts = [`Закрито ${s.closed}`, `перенесено ${s.postponed}`]
  if (s.avoided) parts.push(`найдовше уникаєш: «${s.avoided}»`)
  summaryTextEl.textContent = parts.join(' · ')
}

const OUTCOMES = [
  ['done', '✓ так'],
  ['partial', 'частково'],
  ['notDone', 'ні'],
]

function renderPast() {
  pastEl.hidden = !hasPast()
  if (pastEl.hidden) return
  const now = new Date()
  pastLabelEl.textContent = `Минула година · ${state.currentFrom}–${pad(now.getHours())}:${pad(now.getMinutes())}`
  pastRowsEl.replaceChildren(
    ...state.current.taskIds
      .map(task)
      .filter(Boolean)
      .map((t) => {
        const row = el('div', 'past-row')
        row.appendChild(titleEl(t))
        const seg = el('div', 'seg')
        for (const [value, label] of OUTCOMES) {
          const button = el('button', outcomes.get(t.id) === value ? 'on' : '', label)
          button.addEventListener('click', () => {
            // A second click on the chosen answer takes it back.
            if (outcomes.get(t.id) === value) outcomes.delete(t.id)
            else outcomes.set(t.id, value)
            render()
          })
          seg.appendChild(button)
        }
        row.appendChild(seg)
        return row
      })
  )
}

function unpick(id) {
  picked = picked.filter((p) => p !== id)
  render()
}

function removeButton(id) {
  const x = el('button', 'x', '×')
  x.title = 'Прибрати'
  x.addEventListener('click', () => unpick(id))
  return x
}

function bigCard(t) {
  const card = el('div', 'big')
  const top = el('div', 'big-top')
  const primary = state.primary && state.primary.taskId === t.id ? state.primary : null
  let line = 'обрано'
  if (primary && primary.source === 'schedule') line = `за планом · ${primary.window || t.scheduledAt}`
  else if (primary) line = 'пропоную'
  else if (t.scheduledAt) line = `за планом · ${t.scheduledAt}`
  top.appendChild(el('span', 'big-line', line))
  top.appendChild(kindEl(t))
  card.appendChild(top)

  top.appendChild(removeButton(t.id))

  const main = el('div', 'big-main')
  main.appendChild(titleEl(t))
  const postponed = postponedEl(t)
  if (postponed) main.appendChild(postponed)
  card.appendChild(main)

  const reco = recommendation(t.id)
  const reason = (primary && primary.reason) || (reco && reco.reason)
  if (reason) {
    const r = el('div', 'reason', reason)
    r.title = reason
    card.appendChild(r)
  }
  return card
}

function pickRow(t) {
  const row = el('div', 'pick')
  row.appendChild(titleEl(t))
  const postponed = postponedEl(t)
  if (postponed) row.appendChild(postponed)
  row.appendChild(kindEl(t))
  row.appendChild(removeButton(t.id))
  return row
}

const SUGGESTED = 3

function suggestRow(t) {
  const row = el('div', 'suggest')
  row.appendChild(el('span', 'plus', '+'))
  row.appendChild(titleEl(t))
  const postponed = postponedEl(t)
  if (postponed) row.appendChild(postponed)
  if (t.scheduledAt) row.appendChild(el('span', 'at', t.scheduledAt))
  row.appendChild(kindEl(t))
  row.addEventListener('click', () => pick(t.id))
  return row
}

// Hints (Claude's other picks) first, then everything else still open.
function candidates() {
  const open = state.plan.tasks.filter((t) => t.status === 'planned' && !picked.includes(t.id))
  const hints = state.hints.map(task).filter((t) => t && open.includes(t))
  const rest = open.filter((t) => !hints.includes(t))
  return { hints, all: [...hints, ...rest] }
}

function pick(id) {
  if (picked.length < MAX_PICKS && !picked.includes(id)) picked.push(id)
  searching = false
  query = ''
  render()
}

function addAndPick(text) {
  invoke('add_task', { text }).then((plan) => {
    state.plan = plan
    pick(plan.tasks[plan.tasks.length - 1].id)
  })
}

// With a plan the window takes the height of what it shows; without one it
// keeps the classic size where the textarea fills the window.
const CLASSIC_HEIGHT = 360
let fittedHeight = 0
function fitWindow() {
  requestAnimationFrame(() => {
    const hasPlan = windowEl.classList.contains('has-plan')
    let height = CLASSIC_HEIGHT
    if (hasPlan) {
      const visible = (node) => node && !node.hidden && node.offsetParent !== null
      height = document.querySelector('.titlebar').offsetHeight
      for (const child of document.querySelector('.scroll').children) {
        if (visible(child)) height += child.offsetHeight
      }
      if (visible(bottomEl)) height += bottomEl.offsetHeight
      height += 2
    }
    if (Math.abs(height - fittedHeight) < 2) return
    fittedHeight = height
    invoke('fit_popup', { height })
  })
}

function renderNext() {
  const hasPlan = state.plan.tasks.length > 0
  windowEl.classList.toggle('has-plan', hasPlan)
  nextEl.hidden = !hasPlan
  // With a plan the buttons sit at the very bottom, after the pick; without
  // one they stay in the composer, where they always were.
  bottomEl.hidden = !hasPlan
  const home = hasPlan ? bottomEl : composerFooter
  if (actionsEl.parentElement !== home) home.appendChild(actionsEl)
  if (!hasPlan) return

  lagEl.hidden = !state.lagMinutes
  if (state.lagMinutes) lagEl.textContent = `відстаєш на ${formatLag(state.lagMinutes)}`

  const chosen = picked.map(task).filter(Boolean)
  pickedEl.replaceChildren(...chosen.map((t, i) => (i === 0 ? bigCard(t) : pickRow(t))))

  if (picked.length >= MAX_PICKS) {
    moreEl.replaceChildren()
    return
  }
  if (!searching) {
    // Up to three one-click candidates fill the space a bare "+" left empty;
    // the search is still there for anything else on today's list.
    const { all } = candidates()
    const rows = all.slice(0, SUGGESTED).map(suggestRow)
    const more = el('div', 'more', all.length > SUGGESTED ? `+ інша задача… (${all.length - SUGGESTED})` : '+ інша задача…')
    more.addEventListener('click', () => {
      searching = true
      focusSearch = true
      render()
    })
    moreEl.replaceChildren(...(rows.length ? [el('div', 'suggest-label', 'Ще варто')] : []), ...rows, more)
    return
  }
  renderSearch()
}

function formatLag(minutes) {
  if (minutes < 60) return `${minutes} хв`
  const h = Math.floor(minutes / 60)
  const m = minutes % 60
  return m ? `${h} год ${m} хв` : `${h} год`
}

function renderSearch() {
  const input = el('input', 'search')
  input.placeholder = 'Знайти задачу або написати нову…'
  input.value = query
  const options = el('div', 'options')

  const fill = () => {
    const q = query.trim().toLowerCase()
    const { hints, all } = candidates()
    const matches = all
      .filter((t) => !q || titleOf(t).toLowerCase().includes(q) || t.text.toLowerCase().includes(q))
      .slice(0, 6)
    const rows = matches.map((t) => {
      const row = el('div', 'option')
      row.appendChild(titleEl(t))
      if (hints.includes(t)) row.appendChild(el('span', 'hint-tag', 'підказка'))
      const postponed = postponedEl(t)
      if (postponed) row.appendChild(postponed)
      row.appendChild(kindEl(t))
      row.addEventListener('click', () => pick(t.id))
      return row
    })
    if (q) {
      const add = el('div', 'option add')
      add.appendChild(el('span', 'title', `Додати «${query.trim()}»`))
      add.addEventListener('click', () => addAndPick(query.trim()))
      rows.push(add)
    }
    options.hidden = rows.length === 0
    options.replaceChildren(...rows)
  }

  input.addEventListener('input', () => {
    query = input.value
    fill()
    fitWindow()
  })
  input.addEventListener('keydown', (e) => {
    if (e.key === 'Escape') {
      searching = false
      query = ''
      render()
    } else if (e.key === 'Enter') {
      e.preventDefault()
      const first = options.querySelector('.option')
      if (first) first.click()
    }
  })

  fill()
  moreEl.replaceChildren(input, options)
  if (focusSearch) {
    focusSearch = false
    input.focus()
  }
}

function updatePlan() {
  invoke('get_checkin_state').then(setState)
}

// ---------------------------------------------------------------------------

updateContext()
updatePlan()
// If the popup is already open when another trigger arrives, no second window
// is made: the backend sends this event instead so the placeholder stays fresh.
// The choices already made in the open popup are kept.
listen('refresh-context', () => {
  updateContext()
  updatePlan()
})
// The window may hang around past midnight, when the right to skip renews.
window.addEventListener('focus', updateContext)
setInterval(updateContext, 60 * 1000)

textarea.addEventListener('input', updateState)
saveButton.addEventListener('click', submit)
skipButton.addEventListener('click', () => invoke('skip_note'))
textarea.addEventListener('keydown', (e) => {
  if (e.key === 'Enter' && (e.ctrlKey || e.metaKey)) submit()
})

updateState()
