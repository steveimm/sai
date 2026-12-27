/** A size in bytes, such as `38 MB`. */
export function sizeOf(bytes: number): string {
    if (bytes < 1000) return `${bytes} bytes`
    const [unit, size] = bytes < 1e6 ? ["KB", bytes / 1e3] : ["MB", bytes / 1e6]
    return `${size < 10 ? size.toFixed(1) : Math.round(size)} ${unit}`
}
