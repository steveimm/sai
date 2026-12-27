import { createEffect, createRoot } from "solid-js"
import { oneOf, remembered } from "../remembered.ts"

type Theme = "light" | "dark"

/** Until the user has chosen, it is what public/theme.js has taken from the system. */
const initial = document.documentElement.style.colorScheme === "dark" ? "dark" : "light"
const [theme, setTheme] = remembered<Theme>("theme", initial, oneOf("light", "dark"))

export const isDark = () => theme() === "dark"
export const switchTheme = () => setTheme(isDark() ? "light" : "dark")

// All colors of style.css depend on this property.
createRoot(() =>
    createEffect(() => {
        document.documentElement.style.colorScheme = theme()
    }),
)
