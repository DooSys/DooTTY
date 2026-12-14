# Scan the root filesystem with the distribution's default Linux user.
export LC_ALL=C PATH=/usr/bin:/bin
cd -P -- "$1" || exit 2
# Preserve trailing newlines in the physical path while checking for symlinks.
[ "$(pwd -P && printf '.')" = "$1$(printf '\n.')" ] || exit 2
root_device=$(stat -c %d -- /) || exit 3
[ "$(stat -c %d -- .)" = "$root_device" ] || exit 4
printf '%s\0' "$root_device"

# Device, type, 512-byte blocks, link count, inode, change time, relative path.
# Post-order lets the reader finish each directory as soon as its children end.
format='%D\t%y\t%b\t%n\t%i\t%C@\t%P\0'
if [ "$2" = probe ]; then
    exec find . -maxdepth 1 -xdev -printf "$format"
fi
exec find . -xdev -depth -printf "$format"
