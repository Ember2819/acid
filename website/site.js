const root = document.documentElement
const theme = document.querySelector('#theme')
const pressed = (button, value) => button.setAttribute('aria-pressed', String(value))

pressed(theme, root.dataset.theme === 'dark')
theme.addEventListener('click', () => {
  root.dataset.theme = root.dataset.theme === 'dark' ? 'light' : 'dark'
  pressed(theme, root.dataset.theme === 'dark')
  try {
    localStorage.setItem('acid-theme', root.dataset.theme)
  } catch {}
})

// Move the hills more slowly than the foreground. Cap the travel so the
// three illustrated layers always overlap, even after jumping to an anchor.
const motion = matchMedia('(prefers-reduced-motion: no-preference)')
const landscape = document.querySelector('.landscape')
let frame
function positionLandscape() {
  frame = null
  const distance = motion.matches ? Math.max(0, Math.min(scrollY, landscape.offsetHeight)) : 0
  landscape.style.setProperty('--sky', Math.round(distance * .16) + 'px')
  landscape.style.setProperty('--woods', Math.round(distance * .08) + 'px')
  landscape.style.setProperty('--shore', Math.round(distance * -.025) + 'px')
}
function onScroll() {
  if (!frame) frame = requestAnimationFrame(positionLandscape)
}
addEventListener('scroll', onScroll, { passive: true })
addEventListener('resize', onScroll)
motion.addEventListener('change', onScroll)
positionLandscape()

const workspace = document.querySelector('.workspace')
const terminals = workspace.querySelector('.terminals')
const tabs = [...workspace.querySelectorAll('[role="tab"]')]
const team = document.querySelector('#team')
const teamButton = document.querySelector('#team-button')
const agents = team.querySelectorAll('button')
const overview = document.querySelector('#overview')
let narrow
let showTeam = true
let active = tabs[0]

function displayTeam(visible) {
  team.hidden = !visible
  pressed(teamButton, visible)
}

function selectTerminal(tab) {
  active = tab
  for (const button of tabs) {
    const selected = button === active
    button.setAttribute('aria-selected', String(selected))
    button.tabIndex = selected ? 0 : -1
    document.getElementById(button.getAttribute('aria-controls')).hidden = !selected
  }
  for (const agent of agents) {
    pressed(agent, agent.dataset.terminal === active.getAttribute('aria-controls'))
  }
  displayOverview(false)
}

tabs.forEach((tab, index) => {
  tab.addEventListener('click', () => selectTerminal(tab))
  tab.addEventListener('keydown', event => {
    const next = {
      ArrowRight: (index + 1) % tabs.length,
      ArrowLeft: (index + tabs.length - 1) % tabs.length,
      Home: 0,
      End: tabs.length - 1
    }[event.key]
    if (next === undefined) return
    event.preventDefault()
    selectTerminal(tabs[next])
    active.focus({ preventScroll: true })
  })
})
for (const agent of agents) {
  agent.addEventListener('click', () => {
    selectTerminal(document.getElementById(agent.dataset.terminal + '-tab'))
    if (team.hidden) active.focus({ preventScroll: true })
  })
}

// Populate the overview once from the sample buffers, without duplicating
// tab IDs or reading out a second copy of each terminal to screen readers.
const tiles = document.createElement('div')
tiles.className = 'tiles'
tiles.hidden = true
workspace.querySelector('.panes').append(tiles)
function createTiles() {
  for (const tab of tabs) {
    const tile = document.createElement('button')
    const caption = document.createElement('span')
    caption.className = 'caption'
    caption.append(...tab.cloneNode(true).childNodes)
    const preview = document.createElement('span')
    preview.className = 'tile'
    preview.setAttribute('aria-hidden', 'true')
    const buffer = document.createElement('div')
    buffer.className = 'buffer'
    const content = document.getElementById(tab.getAttribute('aria-controls'))
    buffer.append(...content.cloneNode(true).childNodes)
    preview.append(buffer)
    tile.append(caption, preview)
    tile.addEventListener('click', () => {
      selectTerminal(tab)
      active.focus({ preventScroll: true })
    })
    tiles.append(tile)
  }
}
function displayOverview(visible) {
  if (visible && !tiles.childElementCount) createTiles()
  pressed(overview, visible)
  tiles.hidden = !visible
  terminals.hidden = visible
  displayTeam(!visible && !narrow && showTeam)
}
overview.addEventListener('click', () => displayOverview(tiles.hidden))
teamButton.addEventListener('click', () => {
  const visible = team.hidden
  if (!narrow) showTeam = visible
  if (!tiles.hidden) displayOverview(false)
  displayTeam(visible)
})
new ResizeObserver(([entry]) => {
  const stacked = entry.contentRect.width < 790
  if (stacked === narrow) return
  narrow = stacked
  displayTeam(!narrow && tiles.hidden && showTeam)
}).observe(workspace)

const screenshot = document.querySelector('.screenshot')
const screenImage = screenshot.querySelector('img')
const keys = document.querySelectorAll('.shortcuts button')
for (const key of keys) {
  key.addEventListener('click', () => {
    for (const item of keys) {
      item.setAttribute('aria-expanded', String(key === item))
      document.getElementById(item.getAttribute('aria-controls')).hidden = key !== item
    }
    const title = key.firstChild.textContent.trim()
    screenshot.href = screenImage.src = key.dataset.image
    screenImage.alt = title
    screenshot.setAttribute('aria-label', 'Enlarge ' + title.toLowerCase() + ' screenshot')
  })
}

const viewer = document.querySelector('dialog')
const video = viewer.querySelector('video')
const zoom = viewer.querySelector('.zoom')
const image = zoom.querySelector('img')
const watch = document.querySelector('#watch')
for (const link of [watch, screenshot]) {
  link.addEventListener('click', event => {
    if (event.metaKey || event.ctrlKey || event.shiftKey || event.altKey) return
    event.preventDefault()
    const demo = link === watch
    video.hidden = !demo
    zoom.hidden = demo
    viewer.querySelector('h2').textContent = demo ? 'Acid in action' : screenImage.alt
    if (!demo) {
      image.src = screenImage.src
      image.alt = screenImage.alt
    }
    viewer.showModal()
    if (demo) {
      video.currentTime = 0
      video.play().catch(() => {}) // Native controls are available if autoplay is off.
    } else {
      zoom.scrollLeft = (zoom.scrollWidth - zoom.clientWidth) / 2
      zoom.scrollTop = 0
    }
  })
}
viewer.querySelector('button').addEventListener('click', () => viewer.close())
viewer.addEventListener('click', event => {
  if (event.target === viewer) viewer.close()
})
viewer.addEventListener('close', () => video.pause())

const copy = document.querySelector('#copy-button')
const commands = document.querySelector('#commands')
let resetCopy
copy.addEventListener('click', async () => {
  const status = copy.querySelector('[role="status"]')
  const icon = copy.querySelector('use')
  try {
    await navigator.clipboard.writeText(commands.textContent)
    status.textContent = 'Copied'
    icon.setAttribute('href', '#check')
  } catch {
    window.getSelection().selectAllChildren(commands)
    status.textContent = /Mac/.test(navigator.platform) ? 'Press ⌘C' : 'Press Ctrl+C'
  }
  clearTimeout(resetCopy)
  resetCopy = setTimeout(() => {
    status.textContent = ''
    icon.setAttribute('href', '#copy')
  }, 2200)
})
