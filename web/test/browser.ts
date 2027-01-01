/** What the page needs of a browser before its files can be imported. */
const storage = { getItem: () => null, setItem: () => {}, removeItem: () => {} }

Object.assign(globalThis, {
    addEventListener: () => {},
    // CodeMirror looks at the styles.
    document: {
        visibilityState: "visible",
        addEventListener: () => {},
        removeEventListener: () => {},
        querySelectorAll: () => [],
        documentElement: { style: {} },
    },
    // A wide page with a mouse.
    matchMedia: () => ({ matches: false, addEventListener: () => {} }),
    localStorage: storage,
    sessionStorage: storage,
    history: { replaceState: () => {} },
    location: { hash: "", search: "", protocol: "http:", host: "a" },
})
