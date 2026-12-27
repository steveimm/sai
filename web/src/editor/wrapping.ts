import { oneOf, remembered } from "../remembered.ts"

const [isWrapping, setWrapping] = remembered("wrapping", false, oneOf(true, false))

/** Whether the user wants long lines to be wrapped, in all files. */
export { isWrapping }

export const switchWrapping = () => setWrapping(!isWrapping())
