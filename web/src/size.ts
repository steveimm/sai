const UNITS = ["bytes", "KB", "MB", "GB"]

/** A size in bytes, such as `38 MB`. */
export function sizeOf(bytes: number): string {
    const step = Math.min(UNITS.length - 1, Math.floor(Math.log10(Math.max(1, bytes)) / 3))
    const size = bytes / 1000 ** step
    return `${step > 0 && size < 10 ? size.toFixed(1) : Math.round(size)} ${UNITS[step]}`
}
