use framework "AppKit"
on run argv
    set fileData to (current application's NSData's dataWithContentsOfFile:(item 1 of argv))
    if fileData is missing value then return "fail"
    set typeText to ((current application's NSString's alloc)'s initWithData:fileData encoding:(current application's NSUTF8StringEncoding)) as text
    if typeText is missing value then return "fail"
    if typeText is "" then return "fail"
    tell application "System Events" to keystroke typeText
    return "ok"
end run
