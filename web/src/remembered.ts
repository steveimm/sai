import { type Accessor, createSignal } from "solid-js"

/** That of this tab of the browser, and that of all. */
const STORAGES = ["sessionStorage", "localStorage"] as const

/** What was stored can come from another version of the page. */
type Check<Value> = (stored: Partial<Value> | null) => boolean

/**
 * A signal whose value is still there after a reload. Each tab of the browser has its own, and a new one starts with the last value of all.
 * Without a valid one, it starts with `initial`.
 */
export function remembered<Value>(key: string, initial: Value, isValid: Check<Value>): [Accessor<Value>, (value: Value) => void] {
    const [value, setValue] = createSignal(read(key, initial, isValid))
    const store = (next: Value) => {
        setValue(() => next)
        // Without room, the value counts until the next reload.
        for (const storage of STORAGES) storeItem(storage, key, JSON.stringify(next))
    }
    return [value, store]
}

function read<Value>(key: string, initial: Value, isValid: Check<Value>): Value {
    for (const storage of STORAGES) {
        try {
            const stored = JSON.parse(globalThis[storage].getItem(key) ?? "null")
            if (isValid(stored)) return stored
        } catch {
            // It is not JSON.
        }
    }
    return initial
}

/** Returns whether the browser had room for it. */
export function storeItem(storage: (typeof STORAGES)[number], key: string, text: string): boolean {
    try {
        globalThis[storage].setItem(key, text)
        return true
    } catch {
        return false
    }
}

export function oneOf(...values: unknown[]) {
    return (stored: unknown) => values.includes(stored)
}
