#!/bin/sh
# Starts a new native app from one of the templates (sdk/README.md):
#
#   sh sdk/new_app.sh c|rust FOLDER APP_ID ["App name"]
#
# copies sdk/templates/c or sdk/templates/rust to FOLDER (which must not
# exist yet), gives it your app ID and name, names the program after the
# ID's last part (org.example.notes -> notes.exe), and points it at this
# SDK by absolute path, so FOLDER can be anywhere. Then: sh FOLDER/build.sh
set -e
usage() {
    echo "usage: sh $0 c|rust FOLDER APP_ID [\"App name\"]" >&2
    echo "  APP_ID: reverse-domain, a-z 0-9 . - _ only (e.g. org.example.notes)" >&2
    exit 2
}
[ $# -ge 3 ] && [ $# -le 4 ] || usage
LANG_=$1
DEST=$2
ID=$3
NAME=${4:-$ID}

case $LANG_ in c|rust) ;; *) usage ;; esac
case $ID in
    *[!a-z0-9._-]*|"") echo "$ID: use only a-z 0-9 . - _ in an app ID" >&2; exit 2 ;;
esac
case $NAME in
    *\"*|*\\*) echo "the app name can't hold \" or \\" >&2; exit 2 ;;
esac
[ ! -e "$DEST" ] || { echo "$DEST exists already" >&2; exit 1; }

# This SDK, as an absolute path: in the shell's form for build.sh, and in
# Windows form (C:/...) for Cargo.toml in Git Bash, cargo being a Windows
# program there.
SDK=$(cd "$(dirname "$0")" && pwd)
SDK_CARGO=$(cd "$(dirname "$0")" && (pwd -W 2>/dev/null || pwd))
# The program's name: the ID's last part, as a file and crate name.
PROG=$(printf '%s' "${ID##*.}" | tr -c 'a-z0-9_\n' '_')
case $PROG in [a-z]*) ;; *) PROG=app_$PROG ;; esac

# sed replacement text: escape what sed would read as special.
esc() { printf '%s' "$1" | sed 's/[&|\\]/\\&/g'; }

mkdir -p "$DEST"
for f in "$SDK/templates/$LANG_"/* "$SDK/templates/$LANG_"/.gitignore "$SDK/templates/$LANG_"/.gitattributes "$SDK/templates/$LANG_"/.cargo; do
    [ -e "$f" ] || continue
    case ${f##*/} in build|target|Cargo.lock) continue ;; esac
    cp -R "$f" "$DEST/"
done

sed -i.orig -e "s|^name = .*|name = \"$(esc "$NAME")\"|" -e "s|^id = .*|id = \"$ID\"|" "$DEST/veil.toml"
sed -i.orig -e "s|^APP=counter\$|APP=$PROG|" -e "s|^VEIL_SDK=\${VEIL_SDK:-../..}\$|VEIL_SDK=\${VEIL_SDK:-$(esc "$SDK")}|" "$DEST/build.sh"
if [ "$LANG_" = rust ]; then
    sed -i.orig -e "s|^name = \"counter\"\$|name = \"$PROG\"|" \
        -e "s|^veil = { path = .*|veil = { path = \"$(esc "$SDK_CARGO")/veil\" }|" "$DEST/Cargo.toml"
fi
rm -f "$DEST"/*.orig

echo "$DEST: a new $LANG_ app, \"$NAME\" ($ID), program $PROG.exe."
echo "Build it with: sh $DEST/build.sh"
