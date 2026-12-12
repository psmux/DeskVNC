#!/bin/sh
# After the DeskVNC deb or rpm is installed or updated.
#
# DeskVNC carries DeskVNC Support at /usr/lib/DeskVNCViewer/deskvnc-support.
# The sign in screen service runs its own copy under /usr/local, which only
# root may replace, so DeskVNC itself cannot update it without asking for a
# password. The package is installed as root anyway, so it updates that copy
# here when it is older, and restarts the service. A copy that is the same
# version or newer is left alone. Nothing here may fail the install.

bundled=/usr/lib/DeskVNCViewer/deskvnc-support
[ -x "$bundled" ] || bundled=/usr/lib/deskvncviewer/deskvnc-support
service=/usr/local/lib/deskvnc-support/deskvnc-support
unit=deskvnc-support-login.service

[ -x "$bundled" ] || exit 0
[ -f "$service" ] || exit 0
# Root runs and replaces these, so only root's own plain files: never a link,
# never one anybody else owns or could have put there.
for f in "$bundled" "$service" "$(dirname "$service")"; do
    [ -L "$f" ] && exit 0
    [ "$(stat -c %u "$f" 2>/dev/null)" = 0 ] || exit 0
done

# "DeskVNC Support 0.38.0" -> "0.38.0"
new=$("$bundled" --version 2>/dev/null | awk '{print $NF}')
old=$("$service" --version 2>/dev/null | awk '{print $NF}')
[ -n "$new" ] || exit 0
[ -n "$old" ] || old=0
[ "$new" = "$old" ] && exit 0
newest=$(printf '%s\n%s\n' "$old" "$new" | sort -V | tail -n 1)
[ "$newest" = "$new" ] || exit 0

dir=$(dirname "$service")
partial="$dir/.deskvnc-support.partial"
if cp "$bundled" "$partial" && chmod 755 "$partial" && chown root:root "$partial" \
    && mv -f "$partial" "$service"; then
    echo "Updated the DeskVNC Support sign in screen service from $old to $new"
    systemctl restart "$unit" 2>/dev/null || true
else
    rm -f "$partial"
    echo "Could not update the DeskVNC Support sign in screen service; DeskVNC offers it again"
fi
exit 0
