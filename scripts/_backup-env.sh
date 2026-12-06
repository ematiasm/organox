#!/usr/bin/env bash
#
# Shared helpers for host backup scripts (`backup.sh`, `restore-check.sh`,
# `install-timer.sh`). Sourced, not executed directly.

# Safely read only `BACKUP_*` keys from a deployment `.env` file without
# `source` or `eval`. Handles unquoted whitespace (e.g. `BACKUP_ON_CALENDAR`)
# and `$HOME` expansion in `BACKUP_DIR`. Explicit process environment values
# always win over values in the file.
load_backup_env() {
    local env_file="$1"
    [ -f "$env_file" ] || return 0

    local raw line key val
    while IFS= read -r raw || [ -n "$raw" ]; do
        line="${raw%$'\r'}"
        line="${line#"${line%%[![:space:]]*}"}"
        line="${line%"${line##*[![:space:]]}"}"
        case "$line" in
            ''|'#'*) continue ;;
            *=*) ;;
            *) continue ;;
        esac

        key="${line%%=*}"
        val="${line#*=}"
        key="${key%"${key##*[![:space:]]}"}"
        val="${val#"${val%%[![:space:]]*}"}"
        val="${val%"${val##*[![:space:]]}"}"

        case "$key" in
            BACKUP_DIR|BACKUP_DAILY_KEEP|BACKUP_MONTHLY_KEEP|BACKUP_ON_CALENDAR|BACKUP_DB_USER|BACKUP_DB_NAME) ;;
            *) continue ;;
        esac

        # Strip one pair of matching surrounding quotes.
        if [ "${#val}" -ge 2 ]; then
            if [ "${val:0:1}" = '"' ] && [ "${val: -1}" = '"' ]; then
                val="${val:1:${#val}-2}"
            elif [ "${val:0:1}" = "'" ] && [ "${val: -1}" = "'" ]; then
                val="${val:1:${#val}-2}"
            fi
        fi

        if [ "$key" = "BACKUP_DIR" ]; then
            val="${val//\$HOME/$HOME}"
            val="${val//\$\{HOME\}/$HOME}"
        fi

        if [ -z "${!key:-}" ]; then
            printf -v "$key" '%s' "$val"
        fi
    done < "$env_file"
}

# Return the newest daily dump (`organox-YYYY-MM-DD.dump`) in `$1`, falling
# back to any `organox-*.dump` (e.g. when only monthly snapshots remain).
# Selecting daily dumps first avoids ASCII sort placing `organox-YYYY-MM.dump`
# ahead of `organox-YYYY-MM-DD.dump` (`.` > `-`).
latest_backup_archive() {
    local dir="$1"
    [ -d "$dir" ] || return 0

    local archive
    archive="$(find "$dir" -maxdepth 1 -type f -regextype posix-extended \
        -regex '.*/organox-[0-9]{4}-[0-9]{2}-[0-9]{2}\.dump' \
        | LC_ALL=C sort -r | head -1)"
    if [ -z "$archive" ]; then
        archive="$(find "$dir" -maxdepth 1 -type f -name 'organox-*.dump' \
            | LC_ALL=C sort -r | head -1)"
    fi
    printf '%s\n' "$archive"
}
