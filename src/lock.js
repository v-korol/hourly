const { invoke } = window.__TAURI__.core
const { listen } = window.__TAURI__.event

const timerEl = document.getElementById('timer')
const taskEl = document.getElementById('task')
const barEl = document.getElementById('bar')
const escapeButton = document.getElementById('escape')

function pad(n) {
  return String(n).padStart(2, '0')
}

let task = null
let ticking = null

function render() {
  if (!task || !task.startedAt || !task.durationMinutes) {
    // The task was aborted, finished or re-planned from somewhere else
    // (another check-in, the dashboard): nothing left to lock the screen for.
    invoke('close_focus_lock')
    return
  }

  const totalMs = task.durationMinutes * 60 * 1000
  const startedAtMs = new Date(task.startedAt).getTime()
  const remainingMs = startedAtMs + totalMs - Date.now()

  if (remainingMs <= 0) {
    // The task stays Active: the next check-in's retrospective step is what
    // actually resolves it to done or not, not the timer running out.
    invoke('close_focus_lock')
    return
  }

  const totalSeconds = Math.round(remainingMs / 1000)
  timerEl.textContent = `${Math.floor(totalSeconds / 60)}:${pad(totalSeconds % 60)}`
  taskEl.textContent = task.text
  const elapsed = Math.min(1, Math.max(0, 1 - remainingMs / totalMs))
  barEl.style.width = `${elapsed * 100}%`
}

function refresh() {
  invoke('get_active_task').then((active) => {
    task = active
    render()
  })
}

function start() {
  clearInterval(ticking)
  ticking = setInterval(render, 1000)
  refresh()
}

escapeButton.addEventListener('click', () => {
  if (task) invoke('abort_task', { id: task.id })
})

// Sent when `show_focus_lock` is called on an already-open window (the same
// task started again, or the window somehow survived): re-read the task.
listen('refresh-task', refresh)

start()
