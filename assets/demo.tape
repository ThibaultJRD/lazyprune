# Generates assets/demo.gif with https://github.com/charmbracelet/vhs (macOS):
#
#   cargo build --release && vhs assets/demo.tape
#
# Records the release build of this checkout on the fake projects of
# assets/demo-setup.sh, with a dev server running in one of them. HOME points to
# the demo dir: paths show as ~/Develop/..., and no user config is read. Stop
# your own dev servers first: the Ports tab would show them.

Output assets/demo.gif

Require python3

Set Shell "bash"
Set FontSize 16
Set Width 1400
Set Height 760
Set Padding 12
Set Theme "Catppuccin Mocha"
Set TypingSpeed 60ms

Hide
# The dev server first (output in server.log), then HOME
Type `bash assets/demo-setup.sh >/dev/null && (cd /tmp/lazyprune-demo/Develop/webapp && python3 -m http.server 3000 --bind 127.0.0.1 >/tmp/lazyprune-demo/server.log 2>&1 &)` Enter
Sleep 2s
Type `export PATH="$PWD/target/release:$PATH" PS1='$ ' HOME=/private/tmp/lazyprune-demo` Enter
Type "clear" Enter
Sleep 500ms
Show

# Prune: the scan, then a look at the list
Type "lazyprune ~/Develop" Sleep 400ms Enter
Sleep 2.5s
Type "j" Sleep 700ms
Type "j" Sleep 700ms
Type "j" Sleep 1.2s

# Types panel: moving filters the list, Space selects the whole type
Type "h" Sleep 1s
Type "j" Sleep 1.2s
Type "j" Sleep 1.2s
Type "k" Sleep 1s
Space Sleep 1.5s

# Delete: the confirmation warns about the dev server running in webapp
Type "d" Sleep 3.5s
Escape Sleep 1.2s

# Ports: each port with its project, then its details
Type "2" Sleep 2.5s
Type "l" Sleep 2.5s
Type "q" Sleep 800ms

Hide
Type "pkill -f 'http.server 3000'" Enter
Sleep 500ms
