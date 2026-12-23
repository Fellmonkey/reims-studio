#!/bin/sh
set -eu

__REIMS_PREAMBLE__
log() { echo "reims-provision: $*"; }

# Locate the writable macOS Data volume without touching the Sealed System Volume.
resolve_data_root() {
    cand="$1"
    if [ -n "$cand" ]; then
__REIMS_LIVE_ROOT_GUARD__
        if [ -d "$cand/System/Volumes/Data/private/var/db/dslocal/nodes/Default" ]; then
            echo "$cand/System/Volumes/Data"
            return 0
        fi
        if [ -d "${cand} - Data/private/var/db/dslocal/nodes/Default" ]; then
            echo "${cand} - Data"
            return 0
        fi
        if [ -d "$cand/private/var/db/dslocal/nodes/Default" ]; then
            echo "$cand"
            return 0
        fi
    fi

    for v in /Volumes/*; do
        [ -d "$v" ] || continue
        case "$v" in
            */Installer|*/REIMSHELP|*/REIMSPROV|*/REIMSTOOLS|*/RECOVERY|*/OPENCORE|*/"macOS Base System"|*/"Image Volume")
                continue ;;
        esac
        if diskutil info "$v" 2>/dev/null | grep -Eq 'APFS Volume Role:[[:space:]]*Data'; then
            if [ -d "$v/private/var/db/dslocal/nodes/Default" ]; then
                echo "$v"
                return 0
            fi
        fi
    done

    for v in /Volumes/*; do
        [ -d "$v/private/var/db/dslocal/nodes/Default" ] || continue
        case "$v" in
            */Installer|*/REIMSHELP|*/REIMSPROV|*/REIMSTOOLS|*/RECOVERY|*/OPENCORE|*/"macOS Base System"|*/"Image Volume")
                continue ;;
        esac
        echo "$v"
        return 0
    done

    if command -v diskutil >/dev/null 2>&1; then
        for dev in $(diskutil apfs list 2>/dev/null | awk '/APFS Volume Disk \(Role\):/ && /Data/ {print $6}'); do
            diskutil mount "$dev" >/dev/null 2>&1 || true
            mp=$(diskutil info "$dev" 2>/dev/null | awk -F':[[:space:]]*' '/Mount Point:/ {print $2; exit}')
            if [ -n "$mp" ] && [ -d "$mp/private/var/db/dslocal/nodes/Default" ]; then
                echo "$mp"
                return 0
            fi
        done
    fi
    return 1
}

D=$(resolve_data_root "$TARGET_ARG" || true)
DS="$D/private/var/db/dslocal/nodes/Default"
if [ ! -d "$DS" ] || { [ -z "$D" ] && [ -d "/System/Installation/CDIS" ]; }; then
    log "REIMS_PROVISION_TARGET_FAILED: could not locate target Data volume dslocal node" >&2
    exit 1
fi
log "target data root: ${D:-/}"

# 1. Create local administrator account using SALTED-SHA512-PBKDF2 ShadowHashData
#    only (zero plaintext password on disk):
#    - Live booted macOS (bootinstalld, D=""): talk to opendirectoryd via Apple's
#      native OpenDirectory.framework (JXA NSData) + dseditgroup, which works cleanly
#      with SIP enabled where /private/var/db/dslocal is protected.
#    - Offline Recovery (D="/Volumes/..."): write the dslocal binary plist and
#      admin.plist directly on the target APFS Data volume.
if [ -z "$D" ]; then
    REIMS_ACCOUNT="$ACCOUNT" \
    REIMS_FULL_NAME="$FULL_NAME" \
    REIMS_USER_UID="$USER_UID" \
    REIMS_USER_GID="$USER_GID" \
    REIMS_USER_UUID="$USER_UUID" \
    REIMS_SHADOW_B64="$SHADOW_B64" \
    /usr/bin/osascript -l JavaScript <<'REIMS_OD_JXA_EOF'
ObjC.import('Foundation');
ObjC.import('OpenDirectory');
var env = $.NSProcessInfo.processInfo.environment;
function envStr(k) { return ObjC.unwrap(env.objectForKey(k)); }
var acct = envStr('REIMS_ACCOUNT');
var full = envStr('REIMS_FULL_NAME');
var uid = envStr('REIMS_USER_UID');
var gid = envStr('REIMS_USER_GID');
var uuid = envStr('REIMS_USER_UUID');
var shadowB64 = envStr('REIMS_SHADOW_B64');

var err = Ref();
var node = $.ODNode.nodeWithSessionNameError($.ODSession.defaultSession, '/Local/Default', err);
if (node.isNil()) {
  throw new Error('ODNode open failed: ' + ObjC.unwrap(err[0].localizedDescription));
}
var existing = node.recordWithRecordTypeNameAttributesError('dsRecTypeStandard:Users', acct, $(), $());
if (!existing.isNil()) {
  console.log('reims-provision: live account ' + acct + ' already exists; preserving');
} else {
  var shadowData = $.NSData.alloc.initWithBase64EncodedStringOptions(shadowB64, 0);
  if (shadowData.isNil()) {
    throw new Error('decode ShadowHashData base64 failed');
  }
  var attrs = $.NSMutableDictionary.dictionary;
  function putStr(k, v) { attrs.setObjectForKey($.NSArray.arrayWithObject($(v)), $(k)); }
  putStr('dsAttrTypeStandard:UniqueID', uid);
  putStr('dsAttrTypeStandard:PrimaryGroupID', gid);
  putStr('dsAttrTypeStandard:RealName', full);
  putStr('dsAttrTypeStandard:NFSHomeDirectory', '/Users/' + acct);
  putStr('dsAttrTypeStandard:UserShell', '/bin/zsh');
  putStr('dsAttrTypeStandard:GeneratedUID', uuid);
  putStr('dsAttrTypeStandard:Password', '********');
  putStr('dsAttrTypeStandard:AuthenticationAuthority', ';ShadowHash;HASHLIST:<SALTED-SHA512-PBKDF2>');
  attrs.setObjectForKey($.NSArray.arrayWithObject(shadowData), $('dsAttrTypeNative:ShadowHashData'));

  var createErr = Ref();
  var rec = node.createRecordWithRecordTypeNameAttributesError('dsRecTypeStandard:Users', acct, attrs, createErr);
  if (rec.isNil()) {
    throw new Error('ODNode createRecord failed: ' + ObjC.unwrap(createErr[0].localizedDescription));
  }
  console.log('reims-provision: created live OpenDirectory user ' + acct);
}
REIMS_OD_JXA_EOF
    if [ -x /usr/sbin/dseditgroup ]; then
        /usr/sbin/dseditgroup -o edit -a "$ACCOUNT" -t user admin
    else
        /usr/bin/dscl . -append /Groups/admin GroupMembership "$ACCOUNT"
    fi
    log "added live account $ACCOUNT to admin group"
else
    USER_PLIST="$DS/users/$ACCOUNT.plist"
    mkdir -p "$DS/users"
    if [ ! -f "$USER_PLIST" ]; then
        cat >"$USER_PLIST" <<'REIMS_USER_PLIST_EOF'
__REIMS_USER_PLIST_XML__
REIMS_USER_PLIST_EOF
        /usr/bin/plutil -convert binary1 "$USER_PLIST" 2>/dev/null || true
        chown 0:0 "$USER_PLIST" 2>/dev/null || true
        chmod 600 "$USER_PLIST"
        log "wrote offline local admin user plist $USER_PLIST"
    else
        log "account plist $USER_PLIST already exists; preserving"
    fi

    ADMIN_PLIST="$DS/groups/admin.plist"
    if [ -f "$ADMIN_PLIST" ] && [ -x /usr/libexec/PlistBuddy ]; then
        if ! /usr/libexec/PlistBuddy -c "Print :users" "$ADMIN_PLIST" 2>/dev/null | grep -Eq "^[[:space:]]+$ACCOUNT$"; then
            /usr/libexec/PlistBuddy -c "Add :users array" "$ADMIN_PLIST" 2>/dev/null || true
            /usr/libexec/PlistBuddy -c "Add :users: string $ACCOUNT" "$ADMIN_PLIST"
        fi
        if ! /usr/libexec/PlistBuddy -c "Print :groupmembers" "$ADMIN_PLIST" 2>/dev/null | grep -Eq "^[[:space:]]+$USER_UUID$"; then
            /usr/libexec/PlistBuddy -c "Add :groupmembers array" "$ADMIN_PLIST" 2>/dev/null || true
            /usr/libexec/PlistBuddy -c "Add :groupmembers: string $USER_UUID" "$ADMIN_PLIST"
        fi
        chown 0:0 "$ADMIN_PLIST" 2>/dev/null || true
        chmod 600 "$ADMIN_PLIST" 2>/dev/null || true
        log "added $ACCOUNT to offline admin group plist"
    else
        log "REIMS_PROVISION_ADMIN_FAILED: missing $ADMIN_PLIST or /usr/libexec/PlistBuddy" >&2
        exit 1
    fi
fi

H="$D/Users/$ACCOUNT"
mkdir -p "$H/Desktop" "$H/Documents" "$H/Downloads" "$H/Library/Preferences" "$H/Library/LaunchAgents" "$H/Library/Application Support"

# 2. Mark Setup Assistant completed (user explicitly confirmed Apple SLA before creation).
touch "$D/private/var/db/.AppleSetupDone"
chown 0:0 "$D/private/var/db/.AppleSetupDone" 2>/dev/null || true
chmod 400 "$D/private/var/db/.AppleSetupDone" 2>/dev/null || true
touch "$D/private/var/db/.AppleDiagnosticsSetupDone" 2>/dev/null || true
rm -f "$D/private/var/db/.AppleSetupTermsOfService"* 2>/dev/null || true

SYS_VER="26.9.9"
SYS_BLD="25Z999"
if [ -x /usr/libexec/PlistBuddy ] && [ -f "$D/System/Library/CoreServices/SystemVersion.plist" ]; then
    SYS_VER=$(/usr/libexec/PlistBuddy -c "Print :ProductVersion" "$D/System/Library/CoreServices/SystemVersion.plist" 2>/dev/null || echo "$SYS_VER")
    SYS_BLD=$(/usr/libexec/PlistBuddy -c "Print :ProductBuildVersion" "$D/System/Library/CoreServices/SystemVersion.plist" 2>/dev/null || echo "$SYS_BLD")
fi

SA="$H/Library/Preferences/com.apple.SetupAssistant.plist"
for key in \
    DidSeeAccessibility DidSeeActivationLock DidSeeAppearance DidSeeAppearanceSetup \
    DidSeeApplePaySetup DidSeeAppStore DidSeeAutoUpdatePrompt DidSeeAvatarSetup \
    DidSeeCloudSetup DidSeeiCloudLoginForStorageServices DidSeeIntelligence \
    DidSeeLockdownMode DidSeePrivacy DidSeeScreenTime DidSeeSiriSetup \
    DidSeeSyncSetup DidSeeSyncSetup2 DidSeeTermsOfAddress DidSeeTouchIDSetup \
    DidSeeTrueTone DidSeeWallpaper SkipFirstLoginOptimization MiniBuddyLaunchedPostMigration; do
    defaults write "$SA" "$key" -bool true || true
done
defaults write "$SA" MiniBuddyLaunchReason -int 0 || true
defaults write "$SA" MiniBuddyShouldLaunchToResumeSetup -bool false || true
defaults write "$SA" GestureMovieSeen -string "none" || true
defaults write "$SA" LastSeenCloudProductVersion -string "$SYS_VER" || true
defaults write "$SA" LastSeenBuddyBuildVersion -string "$SYS_BLD" || true
log "configured SetupAssistant skip markers (ver=$SYS_VER build=$SYS_BLD)"

# 3. Apply appearance preference.
GP="$H/Library/Preferences/.GlobalPreferences.plist"
case "$APPEARANCE" in
    dark)
        defaults write "$GP" AppleInterfaceStyle -string "Dark" || true
        defaults delete "$GP" AppleInterfaceStyleSwitchesAutomatically 2>/dev/null || true
        ;;
    auto)
        defaults write "$GP" AppleInterfaceStyleSwitchesAutomatically -bool true || true
        ;;
    light)
        defaults delete "$GP" AppleInterfaceStyle 2>/dev/null || true
        defaults delete "$GP" AppleInterfaceStyleSwitchesAutomatically 2>/dev/null || true
        ;;
esac

# 4. Pre-declare QEMU USB keyboard (vendor 0x0627 = 1575, product 1) as ANSI (40)
#    so Keyboard Setup Assistant does not pop up on first login.
mkdir -p "$D/Library/Preferences"
defaults write "$D/Library/Preferences/com.apple.keyboardtype.plist" keyboardtype -dict-add "1-1575-0" -int 40 || true

# 5. Install the Reims guest agent and its LaunchAgent before the first
#    login: this script runs as root (Recovery offline or the package
#    postinstall), so macOS starts the agent at login like any other user
#    service instead of a bootstrap command being typed into whatever has
#    focus. The files ride the REIMSPROV volume root under GT_PREFIX and
#    are optional: an account-only image keeps working unchanged.
if [ -f "$GT_SRC/${GT_PREFIX}guest-agent" ]; then
    AGENT_DIR="$H/.local/share/reims"
    mkdir -p "$AGENT_DIR" "$H/Library/LaunchAgents" "$H/ReimsShare" "$H/ReimsShareMount"
    for tool in guest-agent wingeom overlayd; do
        if [ -f "$GT_SRC/${GT_PREFIX}$tool" ]; then
            cp "$GT_SRC/${GT_PREFIX}$tool" "$AGENT_DIR/$tool"
            chmod 755 "$AGENT_DIR/$tool"
        fi
    done
    if [ -f "$GT_SRC/${GT_PREFIX}reims-clip-agent.plist" ]; then
        cp "$GT_SRC/${GT_PREFIX}reims-clip-agent.plist" "$H/Library/LaunchAgents/reims-clip-agent.plist"
        chmod 644 "$H/Library/LaunchAgents/reims-clip-agent.plist"
    fi
    if [ -f "$GT_SRC/${GT_PREFIX}guest-tools.conf" ]; then
        cp "$GT_SRC/${GT_PREFIX}guest-tools.conf" "$AGENT_DIR/guest-tools.conf"
        chmod 600 "$AGENT_DIR/guest-tools.conf"
    fi
    [ -f "$AGENT_DIR/overlay.conf" ] || printf 'position=top-right\nautohide_secs=6\nclickthrough=0\nshow_on_start=1\n' > "$AGENT_DIR/overlay.conf" || true
    [ -e "$H/Desktop/ReimsShare" ] || ln -s "/Users/$ACCOUNT/ReimsShare" "$H/Desktop/ReimsShare" 2>/dev/null || true
    log "installed Reims guest agent LaunchAgent"
fi

# 6. Record a lightweight non-blocking completion marker (avoid opening
#    ISA 16550 UART device nodes, which can block under QEMU Q35 and stall bootinstalld).
touch "$D/private/var/db/.reims-provision-done" 2>/dev/null || true
logger "$SERIAL_MARKER" 2>/dev/null || true

chown -R "$USER_UID:$USER_GID" "$H" 2>/dev/null || true
chmod 600 "$SA" "$GP" 2>/dev/null || true
chmod 644 "$D/Library/Preferences/com.apple.keyboardtype.plist" 2>/dev/null || true
if [ -x /usr/bin/plutil ]; then
    /usr/bin/plutil -lint "$SA" >/dev/null 2>&1 || log "warning: SetupAssistant plist lint check failed"
fi
if [ -z "$D" ]; then
    # Running live as root (bootinstalld): flush cfprefsd cache after chown so
    # root-cached preferences do not shadow the new user's SetupAssistant plist.
    /usr/bin/killall -u "$ACCOUNT" cfprefsd 2>/dev/null || true
    /usr/bin/killall cfprefsd 2>/dev/null || true
fi
sync
sync
log "offline provisioning complete"
