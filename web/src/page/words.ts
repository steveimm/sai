/** Whether a text has every word that was typed, or a part of one, in any order. */
export function hasWords(text: string, typed: string): boolean {
    const inText = text.toLowerCase()
    return typed
        .toLowerCase()
        .split(/\s+/)
        .every((word) => inText.includes(word))
}
