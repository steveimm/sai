// Shows the chosen colors from the first moment. src/theme.ts comes only after the page was drawn once.
for (const storage of [localStorage, sessionStorage]) {
    const theme = /^"(light|dark|system)"$/.exec(storage.getItem("theme"))?.[1]
    if (theme) document.documentElement.style.colorScheme = theme === "system" ? "" : theme
}
