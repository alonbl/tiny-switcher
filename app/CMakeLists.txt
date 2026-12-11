set(bundle "${OUTPUT_ROOT}/tiny-switcher.app")
set(executables "${bundle}/Contents/MacOS")
set(swift_binary "${CMAKE_BINARY_DIR}/swift/tiny-switcher-ui")
set(
	SIGNING_IDENTITY "" CACHE STRING
	"Empty uses the local P12; a name/hash uses Keychain signing; '-' opts into ad-hoc signing"
)
set(SIGNING_KEYCHAIN "" CACHE FILEPATH "Optional keychain containing the signing identity")
set(signing_directory "${CMAKE_BINARY_DIR}/signing")
if(SIGNING_KEYCHAIN AND SIGNING_IDENTITY STREQUAL "")
	message(FATAL_ERROR "SIGNING_KEYCHAIN requires an explicit SIGNING_IDENTITY")
endif()
set(signing_options)
if(SIGNING_KEYCHAIN)
	list(
		APPEND signing_options
			--keychain "${SIGNING_KEYCHAIN}"
	)
endif()

tiny_switcher_build_rust(
	TARGET tiny-switcher-bin
	PACKAGE tiny-switcher
	BINARY tiny-switcher
)
add_custom_target(
	create-signing-p12
	COMMAND
		"${CARGO_BINARY_DIRECTORY}/tiny-switcher"
			--create-signing-p12 "${signing_directory}"
	DEPENDS
		tiny-switcher-bin
	VERBATIM
	USES_TERMINAL
)
tiny_switcher_check_rust(
	TARGET rust-check
	PACKAGE tiny-switcher
)
find_package(Git REQUIRED)
add_custom_target(
	build-info
	COMMAND
		"${CMAKE_COMMAND}"
			"-DGIT_EXECUTABLE=${GIT_EXECUTABLE}"
			"-DSOURCE_DIRECTORY=${CMAKE_SOURCE_DIR}"
			"-DOUTPUT_DIRECTORY=${CMAKE_CURRENT_BINARY_DIR}"
			"-DVERSION=${TINY_SWITCHER_VERSION}"
			"-DBUILD=${TINY_SWITCHER_BUILD}"
			-P "${CMAKE_SOURCE_DIR}/cmake/tiny-switcher-build-info.cmake"
	BYPRODUCTS
		"${CMAKE_CURRENT_BINARY_DIR}/BuildInfo.swift"
		"${CMAKE_CURRENT_BINARY_DIR}/Info.plist"
	VERBATIM
)
tiny_switcher_build_swift(
	TARGET swift-ui
	OUTPUT_BINARY "${swift_binary}"
	SOURCES
		"${CMAKE_SOURCE_DIR}/ui/src/TinySwitcherUI.swift"
		"${CMAKE_CURRENT_BINARY_DIR}/BuildInfo.swift"
)
add_dependencies(swift-ui build-info)

find_program(CODESIGN codesign REQUIRED)
find_program(OPEN open REQUIRED)
set(signing_dependencies)
if(SIGNING_IDENTITY STREQUAL "")
	set(
		signing_dependencies
			"${signing_directory}/identity.p12"
			"${signing_directory}/password"
	)
	set(
		signing_commands
		COMMAND
			"${CARGO_BINARY_DIRECTORY}/tiny-switcher"
				--sign-bundle "${signing_directory}" "${bundle}"
	)
else()
	set(
		signing_commands
		COMMAND
			"${CODESIGN}"
				--force
				${signing_options}
				--sign "${SIGNING_IDENTITY}"
				"${executables}/tiny-switcher-ui"
		COMMAND
			"${CODESIGN}"
				--force
				${signing_options}
				--sign "${SIGNING_IDENTITY}"
				"${bundle}"
	)
endif()
set(package_stamp "${CMAKE_CURRENT_BINARY_DIR}/bundle.stamp")
set(
	package_outputs
	"${package_stamp}"
	"${executables}/tiny-switcher"
	"${executables}/tiny-switcher-ui"
	"${bundle}/Contents/Info.plist"
	"${bundle}/Contents/_CodeSignature/CodeResources"
)
file(
	GENERATE
	OUTPUT "${CMAKE_CURRENT_BINARY_DIR}/bundle.config"
	CONTENT "${bundle}\n${CARGO_BINARY_DIRECTORY}\n${swift_binary}\n${SIGNING_IDENTITY}\n${SIGNING_KEYCHAIN}\n${signing_directory}\n${CODESIGN}\n"
)
add_custom_command(
	OUTPUT
		${package_outputs}
	COMMAND
		"${CMAKE_COMMAND}"
			-E rm -f "${package_stamp}"
	COMMAND
		"${CMAKE_COMMAND}"
			-E make_directory "${executables}"
	COMMAND
		"${CMAKE_COMMAND}"
			-E copy_if_different
			"${CARGO_BINARY_DIRECTORY}/tiny-switcher" "${executables}/tiny-switcher"
	COMMAND
		"${CMAKE_COMMAND}"
			-E copy_if_different "${swift_binary}" "${executables}/tiny-switcher-ui"
	COMMAND
		"${CMAKE_COMMAND}"
			-E copy_if_different "${CMAKE_CURRENT_BINARY_DIR}/Info.plist" "${bundle}/Contents/Info.plist"
	${signing_commands}
	COMMAND
		"${CODESIGN}"
			--verify --deep --strict
			"${bundle}"
	COMMAND
		"${CMAKE_COMMAND}"
			-E touch "${package_stamp}"
	DEPENDS
		tiny-switcher-bin
		swift-ui
		build-info
		"${CARGO_BINARY_DIRECTORY}/tiny-switcher"
		"${swift_binary}"
		"${CMAKE_CURRENT_BINARY_DIR}/Info.plist"
		"${CMAKE_CURRENT_LIST_FILE}"
		"${CMAKE_CURRENT_BINARY_DIR}/bundle.config"
		"${CODESIGN}"
		${signing_dependencies}
	VERBATIM
)
add_custom_target(
	app ALL
	COMMAND
		"${CODESIGN}"
			--verify --deep --strict
			"${bundle}"
	DEPENDS
		${package_outputs}
	VERBATIM
)
set_target_properties(
	app
	PROPERTIES
		TINY_SWITCHER_UI "${executables}/tiny-switcher-ui"
		TINY_SWITCHER_BUNDLE "${bundle}"
)
find_program(DITTO ditto REQUIRED)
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
add_dependencies(rust-check app)

configure_file(
	"${CMAKE_SOURCE_DIR}/cmake/tiny-switcher-install.cmake.in"
	"${CMAKE_CURRENT_BINARY_DIR}/install-bundle.cmake"
	@ONLY
)
install(
	SCRIPT "${CMAKE_CURRENT_BINARY_DIR}/install-bundle.cmake"
)
add_custom_target(
	uninstall
	COMMAND
		"${CARGO_BINARY_DIRECTORY}/tiny-switcher"
			--uninstall-bundle "${CMAKE_INSTALL_PREFIX}"
	DEPENDS
		tiny-switcher-bin
	VERBATIM
	USES_TERMINAL
)

add_custom_target(
	swift-check
	COMMAND
		"${swift_binary}"
			--self-test
	DEPENDS
		swift-ui
	VERBATIM
)
add_custom_target(
	check
	DEPENDS
		rust-check
		swift-check
		style-check
		app
)
add_custom_target(
	capture-check
	COMMAND
		"${CMAKE_COMMAND}"
			-E rm -f "${CMAKE_BINARY_DIR}/capture-result.log"
	COMMAND
		"${OPEN}"
			-n
			-W
			--env TINY_SWITCHER_CAPTURE_TEST=1
			--stdout "${CMAKE_BINARY_DIR}/capture-result.log"
			--stderr "${CMAKE_BINARY_DIR}/capture-errors.log"
			"${bundle}"
	COMMAND
		"${CMAKE_COMMAND}"
			"-DRESULT_LOG=${CMAKE_BINARY_DIR}/capture-result.log"
			"-DERROR_LOG=${CMAKE_BINARY_DIR}/capture-errors.log"
			-P "${CMAKE_SOURCE_DIR}/cmake/tiny-switcher-check-capture.cmake"
	DEPENDS
		app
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
