set(bundle "${OUTPUT_ROOT}/tiny-switcher.app")
set(executables "${bundle}/Contents/MacOS")
get_target_property(swift_binary swift-ui TINY_SWITCHER_UI_BINARY)
get_target_property(info_plist build-info TINY_SWITCHER_INFO_PLIST)

tiny_switcher_bundle(
	ALL
	TARGET app
	BUNDLE "${bundle}"
	EXECUTABLE "${CARGO_BINARY_DIRECTORY}/tiny-switcher"
	HELPERS
		"${swift_binary}"
		"${CARGO_BINARY_DIRECTORY}/tiny-switcher-hotkey-guard"
	INFO_PLIST "${info_plist}"
	DEPENDENCIES
		tiny-switcher-bin
		tiny-switcher-hotkey-guard-bin
		swift-ui
		build-info
)
set_target_properties(
	app
	PROPERTIES
		TINY_SWITCHER_UI "${executables}/tiny-switcher-ui"
		TINY_SWITCHER_BUNDLE "${bundle}"
)

find_program(DITTO ditto REQUIRED)
find_program(OPEN open REQUIRED)
set(
	archive
	"${OUTPUT_ROOT}/tiny-switcher-${TINY_SWITCHER_VERSION}-${TINY_SWITCHER_BUILD}-${CMAKE_HOST_SYSTEM_PROCESSOR}.zip"
)
add_custom_target(
	package
	COMMAND
		"${DITTO}"
			-c -k --sequesterRsrc --keepParent
			"${bundle}" "${archive}"
	BYPRODUCTS
		"${archive}"
	DEPENDS
		app
	VERBATIM
)

configure_file(
	"${CMAKE_SOURCE_DIR}/cmake/tiny-switcher-install.cmake.in"
	"${CMAKE_CURRENT_BINARY_DIR}/install-bundle.cmake"
	@ONLY
)
install(
	SCRIPT "${CMAKE_CURRENT_BINARY_DIR}/install-bundle.cmake"
)
# The install script invokes the utility even with an external signing identity.
add_dependencies(app tiny-switcher-tools-bin)
add_custom_target(
	uninstall
	COMMAND
		"${CARGO_BINARY_DIRECTORY}/tiny-switcher-tools"
			--uninstall-bundle "${CMAKE_INSTALL_PREFIX}"
	DEPENDS
		tiny-switcher-tools-bin
	VERBATIM
	USES_TERMINAL
)
add_custom_target(
	run
	COMMAND
		"${OPEN}"
			-W
			--stdout "${CMAKE_BINARY_DIR}/tiny-switcher-output.log"
			--stderr "${CMAKE_BINARY_DIR}/tiny-switcher.log"
			"${CMAKE_INSTALL_PREFIX}/tiny-switcher.app"
	VERBATIM
	USES_TERMINAL
)
