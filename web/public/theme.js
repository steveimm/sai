// Sets the colors before the page is drawn. src/page/theme.ts comes only after that.
const stored = [sessionStorage, localStorage].map((storage) => /^"(light|dark)"$/.exec(storage.getItem("theme"))?.[1])
const theme = stored.find(Boolean) ?? (matchMedia("(prefers-color-scheme: dark)").matches ? "dark" : "light")
document.documentElement.style.colorScheme = theme
// Later changes of the system have no effect.
if (!stored.some(Boolean)) localStorage.setItem("theme", JSON.stringify(theme))
