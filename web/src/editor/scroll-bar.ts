/** In pixels, because in a very long text the slider would be too small to be dragged. */
const MIN_SLIDER = 20

/**
 * A bar next to what scrolls, because the one of the browser cannot be as wide everywhere. The marks are below its slider.
 * Returns what removes it.
 */
export function addScrollBar(scroller: HTMLElement): () => void {
    const [bar, slider] = [document.createElement("div"), document.createElement("div")]
    bar.className = "scroll-bar"
    slider.className = "scroll-slider"
    bar.ariaHidden = "true"
    bar.append(slider)
    scroller.after(bar)

    let [height, length, hidden] = [0, 0, 0]
    const follow = () => (slider.style.translate = `0 ${(scroller.scrollTop / hidden) * (height - length)}px`)
    const measure = () => {
        const { clientHeight, offsetTop, scrollHeight } = scroller
        height = clientHeight
        hidden = scrollHeight - height
        length = Math.max(MIN_SLIDER, height ** 2 / scrollHeight)
        slider.hidden = hidden <= 0
        slider.style.height = `${length}px`
        bar.style.top = `${offsetTop}px`
        bar.style.height = `${height}px`
        follow()
    }
    const observer = new ResizeObserver(measure)
    for (const part of [scroller, ...scroller.children]) observer.observe(part)
    scroller.addEventListener("scroll", follow, { passive: true })

    /** How far the pointer is from the start of the slider. */
    let held = 0
    const drag = ({ clientY }: PointerEvent) => {
        scroller.scrollTop = ((clientY - held - bar.getBoundingClientRect().top) / (height - length)) * hidden
    }
    bar.onpointerdown = (event) => {
        if (event.button !== 0) return
        // The text keeps the focus.
        event.preventDefault()
        bar.setPointerCapture(event.pointerId)
        held = event.target === slider ? event.clientY - slider.getBoundingClientRect().top : length / 2
        drag(event)
    }
    bar.onpointermove = (event) => bar.hasPointerCapture(event.pointerId) && drag(event)
    bar.onwheel = ({ deltaY }) => scroller.scrollBy(0, deltaY)

    return () => {
        observer.disconnect()
        bar.remove()
    }
}
