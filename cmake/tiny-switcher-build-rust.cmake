function(tiny_switcher_build_rust_setup)
	find_program(CARGO cargo REQUIRED)
	set(CARGO "${CARGO}" PARENT_SCOPE)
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
		"TARGET;PACKAGE;BINARY"
		""
	)
	if(NOT ARG_TARGET OR NOT ARG_PACKAGE OR NOT ARG_BINARY OR ARG_UNPARSED_ARGUMENTS)
		message(FATAL_ERROR "tiny_switcher_build_rust requires TARGET, PACKAGE and BINARY")
	endif()
	add_custom_target(
		${ARG_TARGET}
		COMMAND
			${ENV_COMMAND}
				--unset=MAKEFLAGS
				--unset=MFLAGS
				--unset=CARGO_MAKEFLAGS
				"MACOSX_DEPLOYMENT_TARGET=14.0"
				--
			"${CARGO}"
				build
				--locked
				--package "${ARG_PACKAGE}"
				--bin "${ARG_BINARY}"
				--profile "${CARGO_PROFILE}"
				--target-dir "${CARGO_TARGET_DIRECTORY}"
		BYPRODUCTS
			"${CARGO_BINARY_DIRECTORY}/${ARG_BINARY}"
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
		"TARGET;PACKAGE"
		""
	)
	if(NOT ARG_TARGET OR NOT ARG_PACKAGE OR ARG_UNPARSED_ARGUMENTS)
		message(FATAL_ERROR "tiny_switcher_check_rust requires TARGET and PACKAGE")
	endif()
	add_custom_target(
		${ARG_TARGET}
		COMMAND
			${ENV_COMMAND}
				--unset=MAKEFLAGS
				--unset=MFLAGS
				--unset=CARGO_MAKEFLAGS
				--
			"${CARGO}"
				fmt --all -- --check
		COMMAND
			${ENV_COMMAND}
				--unset=MAKEFLAGS
				--unset=MFLAGS
				--unset=CARGO_MAKEFLAGS
				"MACOSX_DEPLOYMENT_TARGET=14.0"
				--
			"${CARGO}"
				check
				--locked
				--package "${ARG_PACKAGE}"
				--profile "${CARGO_PROFILE}"
				--target-dir "${CARGO_TARGET_DIRECTORY}"
		COMMAND
			${ENV_COMMAND}
				--unset=MAKEFLAGS
				--unset=MFLAGS
				--unset=CARGO_MAKEFLAGS
				"MACOSX_DEPLOYMENT_TARGET=14.0"
				--
			"${CARGO}"
				clippy
				--locked
				--all-targets
				--package "${ARG_PACKAGE}"
				--profile "${CARGO_PROFILE}"
				--target-dir "${CARGO_TARGET_DIRECTORY}"
				-- -D warnings
		COMMAND
			${ENV_COMMAND}
				--unset=MAKEFLAGS
				--unset=MFLAGS
				--unset=CARGO_MAKEFLAGS
				"MACOSX_DEPLOYMENT_TARGET=14.0"
				"TINY_SWITCHER_TEST_UI=$<TARGET_PROPERTY:app,TINY_SWITCHER_UI>"
				--
			"${CARGO}"
				test
				--locked
				--package "${ARG_PACKAGE}"
				--profile "${CARGO_PROFILE}"
				--target-dir "${CARGO_TARGET_DIRECTORY}"
		WORKING_DIRECTORY "${CMAKE_SOURCE_DIR}"
		VERBATIM
		USES_TERMINAL
	)
endfunction()
