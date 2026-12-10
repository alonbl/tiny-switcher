set(TINY_SWITCHER_VERSION "0.1.0")
set(TINY_SWITCHER_BUILD "1")

if(
	NOT TINY_SWITCHER_VERSION MATCHES "^(0|[1-9][0-9]*)\\.(0|[1-9][0-9]*)\\.(0|[1-9][0-9]*)$"
	OR NOT TINY_SWITCHER_BUILD MATCHES "^[0-9]+$"
)
	message(FATAL_ERROR "Product versions require numeric major.minor.patch and build number")
endif()
