import { type Accessor, createSignal } from "solid-js"

/** A signal whose value is still there after a reload. */
export function remembered<Value>(key: string, initial: Value): [Accessor<Value>, (value: Value) => void] {
    const [value, setValue] = createSignal(read(key, initial))
    const store = (next: Value) => {
        setValue(() => next)
        localStorage.setItem(key, JSON.stringify(next))
    }
    return [value, store]
}

function read<Value>(key: string, initial: Value): Value {
    try {
        return JSON.parse(localStorage.getItem(key) ?? "") as Value
    } catch {
        return initial
    }
}
