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
    const [value, setValue] = createSignal(recall(key, initial, isValid))
    const set = (next: Value) => {
        setValue(() => next)
        store(key, next)
    }
    return [value, set]
}

/** Without room, the value counts until the next reload. */
export function store(key: string, value: unknown) {
    for (const storage of STORAGES) storeItem(storage, key, JSON.stringify(value))
}

export function recall<Value>(key: string, initial: Value, isValid: Check<Value>): Value {
    const stored = STORAGES.map((storage) => storedItem(storage, key) as Value | null)
    return stored.find((value): value is Value => isValid(value)) ?? initial
}

/** Null when there is none, or when it is not JSON. */
export function storedItem(storage: (typeof STORAGES)[number], key: string): unknown {
    try {
        return JSON.parse(globalThis[storage].getItem(key) ?? "null")
    } catch {
        return null
    }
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

export const isText = (stored: unknown) => typeof stored === "string"

export const isPaths = (stored: unknown): stored is string[] => Array.isArray(stored) && stored.every(isText)
