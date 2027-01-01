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
