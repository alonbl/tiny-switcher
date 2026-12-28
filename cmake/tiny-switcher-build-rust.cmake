function(tiny_switcher_build_rust_setup)
	find_program(CARGO cargo REQUIRED)
	set(CARGO "${CARGO}" PARENT_SCOPE)
	set(
		CARGO_ENV_COMMAND
		${ENV_COMMAND}
			--unset=MAKEFLAGS
			--unset=MFLAGS
			--unset=CARGO_MAKEFLAGS
			"MACOSX_DEPLOYMENT_TARGET=${TINY_SWITCHER_MACOS_MINIMUM}"
		PARENT_SCOPE
	)
	set(CARGO_TARGET_DIRECTORY "${CMAKE_BINARY_DIR}/cargo" PARENT_SCOPE)
	if(CMAKE_BUILD_TYPE STREQUAL "Release")
		set(CARGO_PROFILE release PARENT_SCOPE)
		set(CARGO_BINARY_DIRECTORY "${CMAKE_BINARY_DIR}/cargo/release" PARENT_SCOPE)
	else()
		set(CARGO_PROFILE dev PARENT_SCOPE)
		set(CARGO_BINARY_DIRECTORY "${CMAKE_BINARY_DIR}/cargo/debug" PARENT_SCOPE)
	endif()
endfunction()

function(tiny_switcher_build_rust)
	cmake_parse_arguments(
		PARSE_ARGV 0
		ARG
		""
		"TARGET;PACKAGE"
		"BINARIES"
	)
	if(NOT ARG_TARGET OR NOT ARG_PACKAGE OR NOT ARG_BINARIES OR ARG_UNPARSED_ARGUMENTS)
		message(FATAL_ERROR "tiny_switcher_build_rust requires TARGET, PACKAGE and BINARIES")
	endif()
	set(binary_options)
	set(outputs)
	foreach(binary IN LISTS ARG_BINARIES)
		list(APPEND binary_options --bin "${binary}")
		list(APPEND outputs "${CARGO_BINARY_DIRECTORY}/${binary}")
	endforeach()
	add_custom_target(
		${ARG_TARGET}
		COMMAND
			${CARGO_ENV_COMMAND}
				--
			"${CARGO}"
				build
				--locked
				--package "${ARG_PACKAGE}"
				${binary_options}
				--profile "${CARGO_PROFILE}"
				--target-dir "${CARGO_TARGET_DIRECTORY}"
		BYPRODUCTS
			${outputs}
		WORKING_DIRECTORY "${CMAKE_SOURCE_DIR}"
		VERBATIM
		USES_TERMINAL
	)
endfunction()

function(tiny_switcher_check_rust)
	cmake_parse_arguments(
		PARSE_ARGV 0
		ARG
		""
		"TARGET"
		""
	)
	if(NOT ARG_TARGET OR ARG_UNPARSED_ARGUMENTS)
		message(FATAL_ERROR "tiny_switcher_check_rust requires TARGET")
	endif()
	add_custom_target(
		${ARG_TARGET}
		COMMAND
			${CARGO_ENV_COMMAND}
				--
			"${CARGO}"
				check
				--locked
				--workspace --all-targets
				--profile "${CARGO_PROFILE}"
				--target-dir "${CARGO_TARGET_DIRECTORY}"
		COMMAND
			${CARGO_ENV_COMMAND}
				--
			"${CARGO}"
				clippy
				--locked
				--all-targets
				--workspace
				--profile "${CARGO_PROFILE}"
				--target-dir "${CARGO_TARGET_DIRECTORY}"
				-- -D warnings
		COMMAND
			${CARGO_ENV_COMMAND}
				"TINY_SWITCHER_TEST_UI=$<TARGET_PROPERTY:app,TINY_SWITCHER_UI>"
				"TINY_SWITCHER_TEST_OVERLAY=$<TARGET_PROPERTY:swift-tests,TINY_SWITCHER_FIXTURE>"
				"TINY_SWITCHER_TEST_GUARD=${CARGO_BINARY_DIRECTORY}/tiny-switcher-guard-fixture"
				"TINY_SWITCHER_TEST_UI_FIXTURE=${CARGO_BINARY_DIRECTORY}/tiny-switcher-ui-fixture"
				"TINY_SWITCHER_TEST_DIRECTORY=${CMAKE_BINARY_DIR}"
				--
			"${CARGO}"
				test
				--locked
				--workspace
				--profile "${CARGO_PROFILE}"
				--target-dir "${CARGO_TARGET_DIRECTORY}"
		WORKING_DIRECTORY "${CMAKE_SOURCE_DIR}"
		VERBATIM
		USES_TERMINAL
	)
endfunction()
