import { type Accessor, createSignal } from "solid-js"

/** What was stored can come from another version of the page. */
type Check<Value> = (stored: Partial<Value> | null) => boolean

/** A signal whose value is still there after a reload. Without a valid one, it starts with `initial`. */
export function remembered<Value>(key: string, initial: Value, isValid: Check<Value>): [Accessor<Value>, (value: Value) => void] {
    const [value, setValue] = createSignal(read(key, initial, isValid))
    const store = (next: Value) => {
        setValue(() => next)
        localStorage.setItem(key, JSON.stringify(next))
    }
    return [value, store]
}

function read<Value>(key: string, initial: Value, isValid: Check<Value>): Value {
    try {
        const stored = JSON.parse(localStorage.getItem(key) ?? "null")
        return isValid(stored) ? stored : initial
    } catch {
        return initial
    }
}

export function oneOf(...values: unknown[]) {
    return (stored: unknown) => values.includes(stored)
}
