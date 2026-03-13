# Add this to your .bashrc or .zshrc
# Then press: j<Enter> to jump, or bind it to a key

j() {
    local dir
    dir="$(/home/tdeneire/projects/code/rust/jumper/target/release/djump)"
    if [ -n "$dir" ] && [ "$dir" != "$(pwd)" ]; then
        cd "$dir" || return
    fi
}
