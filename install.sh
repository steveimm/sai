#!/bin/sh
# Installs or updates sai.
# curl -fsSL https://raw.githubusercontent.com/steveimm/sai/main/install.sh | bash
#
# SAI_VERSION      release to install, such as 0.2.0, instead of the latest one
# SAI_INSTALL_DIR  folder for the program, ~/.local/bin by default
set -eu

REPO="steveimm/sai"
RELEASES="${SAI_RELEASES:-https://github.com/$REPO/releases}"
SOURCE="cargo install --locked --git https://github.com/$REPO"

fail() {
	printf 'Error: %s\n' "$1" >&2
	exit 1
}

target() {
	case "$(uname -s)-$(uname -m)" in
	Linux-x86_64) echo x86_64-unknown-linux-gnu ;;
	Linux-aarch64 | Linux-arm64) echo aarch64-unknown-linux-gnu ;;
	Darwin-x86_64) echo x86_64-apple-darwin ;;
	Darwin-arm64) echo aarch64-apple-darwin ;;
	*) fail "There is no release for $(uname -s) on $(uname -m). Build it instead: $SOURCE" ;;
	esac
}

# The page of the latest release redirects to its tag. A private repository needs the GitHub CLI.
latest() {
	page=$(curl -fsSLI -o /dev/null -w '%{url_effective}' "$RELEASES/latest" 2>/dev/null) || page=
	case "$page" in
	*/tag/v*) echo "${page##*/tag/v}" ;;
	*) gh release view --repo "$REPO" --json tagName --jq .tagName 2>/dev/null | sed 's/^v//' ;;
	esac
}

fetch() {
	curl -fsSL -o "$folder/$1" "$RELEASES/download/v$version/$1" 2>/dev/null ||
		gh release download "v$version" --repo "$REPO" --pattern "$1" --dir "$folder" 2>/dev/null ||
		fail "Cannot download $1 of sai $version."
}

verify() {
	if command -v sha256sum >/dev/null; then sha256sum -c "$1"; else shasum -a 256 -c "$1"; fi >/dev/null 2>&1
}

# A function, so that nothing runs when only a part of this script arrives.
main() {
	target=$(target)
	version=${SAI_VERSION:-$(latest)}
	version=${version#v}
	[ -n "$version" ] || fail "No release was found. Build it instead: $SOURCE"
	if [ "$version" = "${SAI_CURRENT:-}" ]; then
		echo "sai $version is the latest version."
		return
	fi

	folder=$(mktemp -d)
	trap 'rm -rf "$folder"' EXIT
	archive="sai-$target.tar.gz"
	echo "Downloading sai $version."
	fetch "$archive"
	fetch "$archive.sha256"
	(cd "$folder" && verify "$archive.sha256") || fail "The checksum of $archive does not match."
	tar -xzf "$folder/$archive" -C "$folder"

	# Renaming within one folder also works while sai is running.
	bin=${SAI_INSTALL_DIR:-$HOME/.local/bin}
	mkdir -p "$bin"
	cp "$folder/sai" "$bin/.sai-new"
	chmod 755 "$bin/.sai-new"
	if ! "$bin/.sai-new" --version >/dev/null 2>&1; then
		rm -f "$bin/.sai-new"
		fail "sai $version does not run on this system. Build it instead: $SOURCE"
	fi
	mv -f "$bin/.sai-new" "$bin/sai"
	echo "Installed sai $version in $bin."
	echo "Changes: https://github.com/$REPO/blob/main/CHANGELOG.md"
	case ":$PATH:" in
	*":$bin:"*) ;;
	*) echo "Add $bin to your PATH to run it as sai." ;;
	esac
}

main
