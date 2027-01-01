#!/bin/bash
# auto-index-brain.sh — PostToolUse hook
# Regenerates brain/index.md when brain/ files are added or removed.
# Emits bare wikilinks — no LLM-generated descriptions.
#
# Changed from upstream so an up-to-date index compares equal and is left alone:
# only the root index is excluded (plans/index stays linked), a section's own
# entrypoint (principles.md) is listed once, and the sort order is fixed.

# Consume hook input
cat > /dev/null

set -euo pipefail
export LC_ALL=C

BRAIN_DIR="${CLAUDE_PROJECT_DIR}/brain"
INDEX="${BRAIN_DIR}/index.md"

[ -d "$BRAIN_DIR" ] || exit 0
[ -f "$INDEX" ] || exit 0

# All .md files except the root index.md — relative paths without .md extension
disk=$(find "$BRAIN_DIR" -name "*.md" ! -path "$INDEX" -type f \
    | sed "s|^${BRAIN_DIR}/||; s|\.md$||" \
    | sort)

# Wikilinks in current index
indexed=$(sed -n 's/.*\[\[\([^]]*\)\]\].*/\1/p' "$INDEX" | sort)

# Exit fast if nothing changed (no new/removed files)
[ "$disk" = "$indexed" ] && exit 0

# --- Drift detected, rebuild ---

# Emit a list of bare wikilinks
emit_files() {
    while IFS= read -r f; do
        [ -z "$f" ] && continue
        echo "- [[$f]]"
    done
}

# Collect all top-level directories
dirs=$(echo "$disk" | grep '/' | sed 's|/.*||' | sort -u)

# Rebuild index
{
    echo "# Brain"
    for section in $dirs; do
        files=$(echo "$disk" | grep "^${section}\(/\|$\)" || true)
        [ -z "$files" ] && continue
        # Capitalize first letter for header
        header="$(echo "$section" | sed 's/./\U&/')"
        printf '\n## %s\n' "$header"
        echo "$files" | emit_files
    done

    # Standalone files (not in any subdirectory)
    standalone=$(echo "$disk" | grep -v '/' | grep -vxF "$dirs" || true)
    if [ -n "$standalone" ]; then
        printf '\n## Other\n'
        echo "$standalone" | emit_files
    fi
} > "$INDEX"
