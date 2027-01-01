const chapters = document.querySelector('.chapters')
const compact = matchMedia('(max-width: 830px)')
function layoutChapters() {
  chapters.open = !compact.matches
  const current = chapters.querySelector('[aria-current]')
  if (chapters.open && current.offsetTop + current.offsetHeight > chapters.clientHeight) {
    chapters.scrollTop = current.offsetTop - chapters.clientHeight / 2
  }
}
compact.addEventListener('change', layoutChapters)
layoutChapters()

const sections = [...document.querySelectorAll('aside a')].map(link => ({
  link, heading: document.getElementById(link.hash.slice(1))
}))
let previous
function markSection() {
  const end = scrollY + innerHeight >= document.documentElement.scrollHeight - 2
  const active = end ? sections.at(-1) : sections.findLast(s => s.heading.getBoundingClientRect().top < 125)
  if (previous === active) return
  previous?.link.removeAttribute('aria-current')
  active?.link.setAttribute('aria-current', 'location')
  previous = active
}
addEventListener('scroll', markSection, { passive: true })
addEventListener('resize', markSection)
markSection()

for (const code of document.querySelectorAll('pre > code')) {
  const sample = document.createElement('div')
  sample.className = 'sample'
  const button = document.createElement('button')
  button.textContent = 'Copy'
  button.className = 'copy-code'
  button.setAttribute('aria-live', 'polite')
  const pre = code.parentElement
  pre.before(sample)
  sample.append(pre, button)
  button.addEventListener('click', async () => {
    try {
      await navigator.clipboard.writeText(code.textContent.trimEnd())
      button.textContent = 'Copied'
    } catch {
      const range = document.createRange()
      range.selectNodeContents(code)
      getSelection().removeAllRanges()
      getSelection().addRange(range)
      button.textContent = 'Selected'
    }
    setTimeout(() => { button.textContent = 'Copy' }, 2000)
  })
}

const find = document.querySelector('#find')
const dialog = document.querySelector('dialog')
const input = dialog.querySelector('input')
const results = document.querySelector('#results')
const statusLine = dialog.querySelector('[role="status"]')
const normalize = text => text.toLowerCase().replace(/[-_+/]/g, ' ')
const index = window.acidDocs.map(doc => ({
  ...doc, label: normalize(doc.heading), page: normalize(doc.title), body: normalize(doc.text)
}))
let selected = 0
function selectResult(position) {
  const links = results.children
  if (!links.length) return
  links[selected]?.removeAttribute('aria-current')
  selected = (position + links.length) % links.length
  links[selected].setAttribute('aria-current', 'true')
  links[selected].scrollIntoView({ block: 'nearest' })
  input.setAttribute('aria-activedescendant', links[selected].id)
}

function search() {
  const query = normalize(input.value).trim()
  const words = query.split(/\s+/)
  const matches = []
  for (const doc of index) {
    if (!query && doc.heading !== doc.title) continue
    const fields = [doc.label, doc.page, doc.body]
    if (!words.every(word => fields.some(field => field.includes(word)))) continue
    // A page about review should outrank a section on tab previews.
    const score = !query ? 0 :
      (doc.label === query ? 30 : doc.label.startsWith(query) ? 20 : doc.label.includes(query) ? 10 : 0) +
      (doc.title === doc.heading ? 3 : 0) +
      words.reduce((sum, word) => sum + (doc.label.includes(word) ? 4 : doc.page.includes(word) ? 2 : 1), 0)
    matches.push({ doc, score })
  }
  matches.sort((a, b) => b.score - a.score)
  results.replaceChildren()
  input.removeAttribute('aria-activedescendant')
  selected = 0
  for (const { doc } of matches) {
    const link = document.createElement('a')
    link.id = 'result-' + results.childElementCount
    link.href = doc.url
    link.textContent = doc.title === doc.heading ? doc.title : doc.title + ' › ' + doc.heading
    if (query && doc.text) {
      const snippet = document.createElement('span')
      const word = words.find(word => doc.body.includes(word))
      const start = word ? Math.max(0, doc.body.indexOf(word) - 42) : 0
      snippet.textContent = (start ? '…' : '') + doc.text.slice(start, start + 135) + (doc.text.length > start + 135 ? '…' : '')
      link.append(snippet)
    }
    results.append(link)
  }
  statusLine.textContent = matches.length
    ? matches.length + (query ? matches.length === 1 ? ' result' : ' results' : ' guides')
    : 'No results. Try a shorter search.'
  results.scrollTop = 0
  selectResult(0)
}

function openSearch() {
  if (!dialog.open) dialog.showModal()
  input.value = ''
  input.focus()
  search()
}
if (/Mac|iPhone|iPad/.test(navigator.platform)) find.querySelector('kbd').textContent = '⌘ K'
find.hidden = false
find.addEventListener('click', openSearch)
dialog.querySelector('button').addEventListener('click', () => dialog.close())
dialog.addEventListener('click', event => {
  if (event.target === dialog || event.target.closest('#results a')) dialog.close()
})
input.setAttribute('aria-controls', results.id)
input.addEventListener('input', search)
input.addEventListener('keydown', event => {
  if (event.key === 'Enter') results.children[selected]?.click()
  else if (event.key === 'ArrowDown') selectResult(selected + 1)
  else if (event.key === 'ArrowUp') selectResult(selected - 1)
  else return
  event.preventDefault()
})
addEventListener('keydown', event => {
  if ((event.key === '/' && !dialog.open) || ((event.metaKey || event.ctrlKey) && event.key.toLowerCase() === 'k')) {
    event.preventDefault()
    openSearch()
  }
})
