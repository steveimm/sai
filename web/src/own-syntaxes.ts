import { indentUnit, LanguageSupport, StreamLanguage } from "@codemirror/language"
import { simpleMode } from "@codemirror/legacy-modes/mode/simple-mode"
import { Prec } from "@codemirror/state"
import { tags } from "@lezer/highlight"

const languageData = { commentTokens: { line: "#" } }
const FUNCTIONS =
    "abspath|addprefix|addsuffix|and|basename|call|dir|error|eval|file|filter|filter-out|findstring|firstword|flavor|foreach|if|info|join|" +
    "lastword|notdir|or|origin|patsubst|realpath|shell|sort|strip|subst|suffix|value|warning|wildcard|word|wordlist|words"

/** A line that starts with a tab is a command, so what only counts at the start of a line does not match there. */
const makeMode = simpleMode({
    start: [
        { regex: /#.*/, token: "comment" },
        { regex: /\t[@+-]*/, token: "operator", sol: true },
        {
            regex: / *(?:-?include|sinclude|ifn?eq|ifn?def|else|endif|define|endef|export|unexport|override|undefine|private|vpath)\b/,
            token: "keyword",
            sol: true,
        },
        { regex: /\.[A-Z_]+(?=\s*:)/, token: "keyword", sol: true },
        { regex: /[\w.-]+(?=\s*(?:[?+!]|:{1,3})?=)/, token: "variableName" },
        { regex: /[^\s:=#$][^:=#$]*?(?=\s*::?(?!=))/, token: "target", sol: true },
        { regex: new RegExp(`\\$[({](?:${FUNCTIONS})(?=[\\s,])`), token: "keyword" },
        { regex: /\$\$?(?:[({][\w.@<^?*%+|-]+[)}]?|[\w@<^?*%+|])/, token: "variableName" },
        { regex: /\{\{.*?\}\}/, token: "variableName" },
        { regex: /"(?:[^"\\]|\\.)*"|'[^']*'/, token: "string" },
        { regex: /[?+!]?=|:{1,3}=?/, token: "operator" },
        { regex: /[\w./-]+/ },
    ],
    languageData,
})
/** A command has to start with a tab. */
export const makefile = new LanguageSupport(
    StreamLanguage.define({ ...makeMode, tokenTable: { target: tags.function(tags.variableName) } }),
    Prec.high(indentUnit.of("\t")),
)

const ignoreMode = simpleMode({
    start: [
        { regex: /#.*/, token: "comment", sol: true },
        { regex: /[!*?[\]]+/, token: "operator" },
    ],
    languageData,
})
/** Such as `.gitignore`. */
export const ignore = new LanguageSupport(StreamLanguage.define(ignoreMode))

const string = /"(?:[^"\\]|\\.)*"/
const jsonMode = simpleMode({
    start: [
        { regex: new RegExp(`${string.source}(?=\\s*:)|[\\w$]+(?=\\s*:)`), token: "propertyName" },
        { regex: string, token: "string" },
        { regex: /\/\/.*/, token: "comment" },
        { regex: /\/\*/, token: "comment", next: "comment" },
        { regex: /-?\d[\d.eE+-]*/, token: "number" },
        { regex: /\b(?:true|false|null)\b/, token: "bool" },
    ],
    comment: [
        { regex: /.*?\*\//, token: "comment", next: "start" },
        { regex: /.+/, token: "comment" },
    ],
    languageData: { commentTokens: { line: "//", block: { open: "/*", close: "*/" } } },
})
/** The package for JSON knows no comments. */
export const jsonWithComments = new LanguageSupport(StreamLanguage.define(jsonMode))
