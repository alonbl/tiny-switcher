{ print }
/^[[:space:]]*\/\/ tiny-switcher: incremental-check[[:space:]]*$/ {
  print statement
  matches++
}
END {
  if (matches != 1) {
    print "Expected exactly one incremental-check anchor in " FILENAME > "/dev/stderr"
    exit 1
  }
}
