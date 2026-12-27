import { EditorView } from "@codemirror/view"

const wave = (color: string) => ({
    backgroundImage: "none",
    textDecoration: `underline wavy 1px var(--${color})`,
    textDecorationSkipInk: "none",
    textUnderlineOffset: "3px",
})

/** How the errors in the code look, and everything that appears above it. */
export const tooltips = EditorView.theme({
    ".cm-lintRange-error": wave("red"),
    ".cm-lintRange-warning": wave("yellow"),
    ".cm-lintRange-info": wave("dim"),
    ".cm-lintPoint:after": { borderBottomColor: "var(--red)" },
    ".cm-lintPoint-warning:after": { borderBottomColor: "var(--yellow)" },
    // It stands where the arrow for folding is, so nothing moves.
    ".cm-foldGutter .cm-lamp": { color: "var(--yellow)", cursor: "pointer" },
    ".cm-foldGutter .cm-lamp:before": { content: "'◆'" },
    ".cm-foldGutter .cm-lamp > *": { display: "none" },
    ".cm-tooltip.cm-new-name.wrong": { color: "var(--red)", borderColor: "var(--red)" },
    ".cm-tooltip.cm-new-name": {
        margin: 0,
        padding: "2px 4px",
        width: "240px",
        border: "1px solid var(--accent)",
        color: "inherit",
        backgroundColor: "var(--background)",
        font: "var(--size) var(--code-font)",
        outline: "none",
    },

    ".cm-link": { textDecoration: "underline", cursor: "pointer" },
    ".cm-snippetField": { backgroundColor: "var(--hover)" },

    ".cm-tooltip": {
        border: "1px solid var(--line)",
        color: "var(--text)",
        backgroundColor: "var(--background)",
        fontFamily: "var(--font)",
    },
    ".cm-tooltip.cm-tooltip-hover, .cm-tooltip.cm-note, .cm-lsp-signature-tooltip, .cm-tooltip.cm-completionInfo": {
        maxWidth: "min(560px, 90vw)",
        maxHeight: "300px",
        overflow: "auto",
        borderRadius: 0,
        overflowWrap: "anywhere",
    },
    ".cm-tooltip-section:not(:first-child)": { borderTopColor: "var(--line)" },
    ".cm-diagnostic, .cm-tooltip.cm-note": { margin: 0, padding: "4px 8px", borderLeft: "none", whiteSpace: "pre-wrap" },
    ".cm-tooltip.cm-note": { borderLeft: "1px solid var(--line)" },
    ".cm-diagnostic-error, .cm-note.error": { color: "var(--red)" },
    ".cm-diagnostic-warning, .cm-note.warning": { color: "var(--yellow)" },
    ".cm-diagnosticSource": { color: "var(--dim)", fontSize: "var(--small-size)", opacity: 1 },

    ".cm-tooltip.cm-tooltip-autocomplete > ul": { maxHeight: "242px", fontFamily: "var(--code-font)" },
    ".cm-tooltip.cm-tooltip-autocomplete > ul > li": { display: "flex", gap: "16px", padding: "0 8px", lineHeight: "20px" },
    ".cm-tooltip.cm-tooltip-autocomplete > ul > hr": { margin: 0, border: "none", borderTop: "1px solid var(--line)" },
    // Between two lists it cannot be used for a moment, which nobody has to see.
    ".cm-tooltip.cm-tooltip-autocomplete > ul > li[aria-selected]": { color: "inherit", background: "var(--selected)" },
    ".cm-completionLabel": { flex: "none", maxWidth: "400px", overflow: "hidden", textOverflow: "ellipsis" },
    ".cm-completionMatchedText": { color: "var(--accent)", textDecoration: "none" },
    ".cm-completionDetail": {
        flex: 1,
        margin: 0,
        color: "var(--dim)",
        fontStyle: "normal",
        overflow: "hidden",
        textAlign: "right",
        textOverflow: "ellipsis",
    },
    ":is(.cm-kind-function, .cm-kind-method) .cm-completionLabel": { color: "var(--code-function)" },
    ":is(.cm-kind-class, .cm-kind-interface, .cm-kind-type, .cm-kind-namespace) .cm-completionLabel": { color: "var(--code-type)" },
    ".cm-kind-keyword .cm-completionLabel": { color: "var(--code-keyword)" },
    ".cm-kind-constant .cm-completionLabel": { color: "var(--code-constant)" },
    ".cm-tooltip.cm-completionInfo": { padding: 0, whiteSpace: "normal" },

    // It is there while the user writes, so it must not cover much.
    ".cm-tooltip.cm-lsp-signature-tooltip": { maxHeight: "120px", padding: "4px 8px" },
    ".cm-lsp-signature-tooltip .cm-lsp-signature": { fontFamily: "var(--code-font)" },
    ".cm-lsp-signature-tooltip .cm-lsp-active-parameter": { color: "var(--accent)" },
    ".cm-lsp-signature-tooltip .cm-lsp-signature-num": {
        position: "static",
        color: "var(--dim)",
        fontFamily: "inherit",
        fontSize: "var(--small-size)",
    },
    ".cm-lsp-documentation": { padding: "4px 8px" },
    ".cm-lsp-signature-tooltip .cm-lsp-documentation": { fontSize: "inherit" },
    ".cm-lsp-documentation > :first-child": { marginTop: 0 },
    ".cm-lsp-documentation > :last-child": { marginBottom: 0 },
    ".cm-lsp-documentation p, .cm-lsp-documentation pre, .cm-lsp-documentation ul, .cm-lsp-documentation ol": { margin: "8px 0" },
    ".cm-lsp-documentation ul, .cm-lsp-documentation ol": { paddingLeft: "20px" },
    ".cm-lsp-documentation pre, .cm-lsp-documentation code": {
        fontFamily: "var(--code-font)",
        fontSize: "var(--size)",
        whiteSpace: "pre-wrap",
    },
    ".cm-lsp-documentation :is(h1, h2, h3, h4, h5, h6)": { margin: "8px 0", fontSize: "inherit" },
    ".cm-lsp-documentation hr": { border: "none", borderTop: "1px solid var(--line)" },
    ".cm-lsp-documentation a": { color: "var(--accent)" },
})
