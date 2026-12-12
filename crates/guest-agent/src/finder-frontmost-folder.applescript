use framework "AppKit"
on run
    set winCount to 0
    tell application "Finder"
        set winCount to count of windows
        if winCount > 0 then
            try
                return POSIX path of (target of front window as alias)
            on error
                return ""
            end try
        end if
    end tell
    return POSIX path of (path to desktop folder)
end run
