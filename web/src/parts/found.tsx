import { folderOf, nameIn } from "../paths.ts"
import type { Match } from "../types/Match.ts"
import { FileIcon } from "./file-icon.tsx"

/** The icon and the name of a file in a list, and its folder behind it. A long one loses its start, because the end says more. */
export function FileName(props: { path: string; isFolder?: boolean }) {
    return (
        <span class="found">
            <FileIcon path={props.path} isFolder={props.isFolder} />
            <span class="one-line">{nameIn(props.path)}</span>
            <span class="folder path">
                <bdi>{folderOf(props.path)}</bdi>
            </span>
        </span>
    )
}

/** A match in its line. */
export function MatchText(props: { match: Pick<Match, "before" | "text" | "after"> }) {
    return (
        <>
            {props.match.before}
            <mark>{props.match.text}</mark>
            {props.match.after}
        </>
    )
}
