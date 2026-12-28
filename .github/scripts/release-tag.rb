def release_parts(tag)
  match = tag.is_a?(String) && /\Av(0|[1-9]\d*)\.(0|[1-9]\d*)\.(0|[1-9]\d*)-(\d+)\z/.match(tag)
  abort "::error::Cannot compare release tag #{tag.inspect}; expected vVERSION-BUILD" unless match

  match.captures
end

release_parts(ARGV.fetch(0)) if $PROGRAM_NAME == __FILE__
