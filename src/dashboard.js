const { invoke } = window.__TAURI__.core

const countdownEl = document.getElementById('countdown')
const listEl = document.getElementById('list')
const todayEl = document.getElementById('today')
const scoreEl = document.getElementById('score')
const scoreRingEl = document.getElementById('scoreRing')
const scoreValueEl = document.getElementById('scoreValue')
const timelineEl = document.getElementById('timeline')
const untimedEl = document.getElementById('untimed')
const addTaskInput = document.getElementById('addTask')

document.getElementById('recordNow').addEventListener('click', () => invoke('record_now'))
document.getElementById('openSettings').addEventListener('click', () => invoke('open_settings'))

// Kept for the "now" line in the timeline, which shows the same countdown.
let remainingMin = null

function renderCountdown({ activeAccumulatedMs, activeHourMs, paused }) {
  if (paused) {
    remainingMin = null
    countdownEl.textContent = '⏸ paused (sleep/locked)'
    countdownEl.classList.add('paused')
  } else {
    remainingMin = Math.max(0, Math.ceil((activeHourMs - activeAccumulatedMs) / 60000))
    countdownEl.textContent = `~${remainingMin} min of activity`
    countdownEl.classList.remove('paused')
  }
  updateNowLabel()
}

function renderEntries(entries) {
  listEl.replaceChildren()

  if (!entries.length) {
    const empty = document.createElement('div')
    empty.className = 'empty'
    empty.textContent = 'No entries in the last 30 days'
    listEl.appendChild(empty)
    return
  }

  let currentDay = null
  for (const entry of entries) {
    if (entry.date !== currentDay) {
      currentDay = entry.date
      const dayLabel = document.createElement('div')
      dayLabel.className = 'day-label'
      dayLabel.textContent = currentDay
      listEl.appendChild(dayLabel)
    }

    const row = document.createElement('div')
    row.className = 'entry'
    const time = document.createElement('div')
    time.className = 'entry-time'
    time.textContent = entry.time
    const text = document.createElement('div')
    text.className = 'entry-text'
    text.textContent = entry.text
    row.append(time, text)
    listEl.appendChild(row)
  }
}

// ---------------------------------------------------------------------------
// The day: score, the timeline of timed tasks with "now" in it, then the
// tasks without a time. Never triggers a claude analysis: that only happens
// right before the check-in popup appears. This just reads what was saved.

let showDone = false
let nowLabelEl = null

function pad(n) {
  return String(n).padStart(2, '0')
}

function el(tag, className, text) {
  const node = document.createElement(tag)
  if (className) node.className = className
  if (text !== undefined) node.textContent = text
  return node
}

function titleOf(t) {
  return t.title && t.title.trim() ? t.title : t.text
}

function minuteOf(hm) {
  const [h, m] = hm.split(':').map(Number)
  return h * 60 + m
}

function updateNowLabel() {
  if (!nowLabelEl) return
  const now = new Date()
  const time = `${pad(now.getHours())}:${pad(now.getMinutes())}`
  nowLabelEl.textContent = remainingMin === null ? time : `${time} · наступний чек-ін ~${remainingMin} хв`
}

function refreshToday() {
  invoke('get_today_tasks').then(renderToday)
}

function act(command, args) {
  invoke(command, args).then(refreshToday)
}

function minutesOf(plan, t) {
  const reco = (plan.recommendations || []).find((r) => r.taskId === t.id)
  return t.suggestedMinutes || (reco && reco.suggestedMinutes) || 25
}

// "Відійти" only exists for away tasks: it is what locks the screen.
function goButton(plan, t) {
  if (t.kind !== 'away' || t.status !== 'planned') return null
  const minutes = minutesOf(plan, t)
  const go = el('button', 'go', `Відійти · ${minutes} хв`)
  go.addEventListener('click', () => act('start_task', { id: t.id, minutes }))
  return go
}

function dotEl(t) {
  const dot = el('div', t.status === 'done' ? 'dot done' : 'dot')
  dot.title = t.status === 'done' ? 'Повернути' : 'Зроблено'
  dot.addEventListener('click', () => act('complete_task', { id: t.id }))
  return dot
}

function nameEl(t, pickable) {
  const name = el('span', pickable ? 'name pickable' : 'name', titleOf(t))
  name.title = pickable ? `${t.text}\n\nКлік — додати в «Зараз» або прибрати` : t.text
  if (pickable) name.addEventListener('click', () => act('commit_task', { id: t.id }))
  return name
}

function extras(row, plan, t) {
  if (t.postponed > 0) row.appendChild(el('span', 'postponed', `↻${t.postponed}`))
  const go = goButton(plan, t)
  if (go) row.appendChild(go)
}

function timedRow(plan, t, nowMin) {
  const past = minuteOf(t.scheduledAt) < nowMin
  const row = el('div', `row is-${t.status}${past ? ' past' : ''}`)
  row.appendChild(el('span', 'time', t.scheduledAt))
  if (past && t.status !== 'done') {
    const mark = el('span', 'mark no', '✗')
    mark.title = 'Зроблено'
    mark.style.cursor = 'pointer'
    mark.addEventListener('click', () => act('complete_task', { id: t.id }))
    row.appendChild(mark)
  } else if (past) {
    row.appendChild(el('span', 'mark ok', '✓'))
  } else {
    const slot = el('span', 'mark-slot')
    slot.appendChild(dotEl(t))
    row.appendChild(slot)
  }
  row.appendChild(nameEl(t, t.status !== 'done'))
  if (t.kind === 'away' && t.status === 'planned' && !past) {
    row.appendChild(el('span', 'badge', `🔒 о ${t.scheduledAt}`))
  } else {
    extras(row, plan, t)
  }
  return row
}

function nowCard(plan, ids) {
  const tasks = ids.map((id) => plan.tasks.find((t) => t.id === id)).filter(Boolean)
  if (!tasks.length) return null
  const card = el('div', 'now-card')
  card.appendChild(el('div', 'now-title', 'Зараз'))
  for (const t of tasks) {
    const row = el('div', `row is-${t.status}`)
    const slot = el('span', 'mark-slot')
    slot.appendChild(dotEl(t))
    row.appendChild(slot)
    row.appendChild(nameEl(t, true))
    if (t.postponed > 0) row.appendChild(el('span', 'postponed', `↻${t.postponed}`))
    row.appendChild(goButton(plan, t) || el('span', 'kind', t.kind === 'away' ? '🚶' : '💻'))
    card.appendChild(row)
  }
  return card
}

function plainRow(plan, t) {
  const row = el('div', `row is-${t.status}`)
  const slot = el('span', 'mark-slot')
  slot.appendChild(dotEl(t))
  row.appendChild(slot)
  row.appendChild(nameEl(t, t.status === 'planned'))
  extras(row, plan, t)
  return row
}

function renderToday(state) {
  const plan = state && state.plan
  if (!plan || plan.tasks.length === 0) {
    todayEl.hidden = true
    nowLabelEl = null
    return
  }
  todayEl.hidden = false

  const { kept, total } = state.score
  scoreEl.hidden = total === 0
  if (total > 0) {
    scoreRingEl.setAttribute('stroke-dasharray', `${(kept / total) * 100} 100`)
    scoreValueEl.textContent = `${kept} з ${total} годин`
  }

  const now = new Date()
  const nowMin = now.getHours() * 60 + now.getMinutes()
  const currentIds = state.current ? state.current.taskIds : []
  const notNow = (t) => !currentIds.includes(t.id)

  // The timeline: timed tasks around a "now" line, with what this hour is
  // for right under it.
  const timed = plan.tasks
    .filter((t) => t.scheduledAt && t.status !== 'skipped' && notNow(t))
    .sort((a, b) => minuteOf(a.scheduledAt) - minuteOf(b.scheduledAt))
  const before = timed.filter((t) => minuteOf(t.scheduledAt) < nowMin)
  const after = timed.filter((t) => minuteOf(t.scheduledAt) >= nowMin)
  const line = el('div', 'now-line')
  nowLabelEl = el('span')
  line.appendChild(nowLabelEl)
  updateNowLabel()
  const card = nowCard(plan, currentIds)
  timelineEl.replaceChildren(
    ...before.map((t) => timedRow(plan, t, nowMin)),
    line,
    ...(card ? [card] : []),
    ...after.map((t) => timedRow(plan, t, nowMin))
  )

  // Without a time: still open first; what is done folds away.
  const untimed = plan.tasks.filter((t) => !t.scheduledAt && notNow(t))
  const open = untimed.filter((t) => t.status === 'planned' || t.status === 'active')
  const done = untimed.filter((t) => t.status === 'done')
  const nodes = []
  if (open.length) {
    nodes.push(el('div', 'group', 'Без часу'))
    nodes.push(...open.map((t) => plainRow(plan, t)))
  }
  if (done.length) {
    const toggle = el('div', 'group toggle', `${showDone ? '▾' : '▸'} Зроблено (${done.length})`)
    toggle.addEventListener('click', () => {
      showDone = !showDone
      renderToday(state)
    })
    nodes.push(toggle)
    if (showDone) nodes.push(...done.map((t) => plainRow(plan, t)))
  }
  untimedEl.replaceChildren(...nodes)
}

addTaskInput.addEventListener('keydown', (e) => {
  if (e.key !== 'Enter') return
  const text = addTaskInput.value.trim()
  if (!text) return
  addTaskInput.value = ''
  invoke('add_task', { text }).then(refreshToday)
})

// The window is created once and only shown and hidden, so the entries are
// read from disk each time it is shown. The countdown is a cheap in-memory
// value, refreshed every second while the flyout is visible.
const { listen } = window.__TAURI__.event
let ticking = null

function refresh() {
  invoke('get_dashboard_data').then((data) => {
    renderEntries(data.entries)
    renderCountdown(data)
    listEl.scrollTop = 0
  })
  refreshToday()
}

function startTicking() {
  clearInterval(ticking)
  ticking = setInterval(() => invoke('get_tick_state').then(renderCountdown), 1000)
}

listen('dashboard-shown', () => {
  refresh()
  startTicking()
})
listen('dashboard-hidden', () => clearInterval(ticking))
refresh()
