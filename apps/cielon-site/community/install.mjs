// Renders the verified macOS Terminal installer for Cielon Community.
import { communityBundleId } from './release.mjs'

const TEMPLATE = `#!/usr/bin/ruby
# Cielon Community for Apple Silicon. Run as the intended Mac user without sudo.
require 'digest'
require 'fileutils'
require 'open3'
require 'tmpdir'

module CielonCommunity
  extend self
  APP = 'Cielon Community.app'
  BUNDLE_ID = '__BUNDLE_ID__'
  VERSION = '__VERSION__'
  SHA = '__SHA__'
  CDHASH = '__CDHASH__'
  DOWNLOAD = '__DOWNLOAD_URL__'
  NOTARIZED = __NOTARIZED__

  def download(file)
    puts 'Downloading Cielon Community __VERSION__ (__SIZE_MIB__ MiB)…'
    status, result = Open3.capture2(
      '/usr/bin/curl', '-q', '-f', '-sS', '-L',
      '--proto', '=https', '--proto-redir', '=https',
      '--max-redirs', '5', '--max-time', '600',
      '-o', file, '-w', '%{http_code}', DOWNLOAD
    )
    abort 'Download failed. Check your connection and retry.' unless result.success? && status == '200'
  end

  def present?(path)
    File.exist?(path) || File.symlink?(path)
  end

  def check_bundle(path)
    abort 'Unexpected app path.' if File.symlink?(path) || !File.directory?(path)
    id, ok = Open3.capture2('/usr/libexec/PlistBuddy', '-c', 'Print :CFBundleIdentifier',
                            File.join(path, 'Contents/Info.plist'))
    abort 'Unexpected application. Existing copy left unchanged.' unless ok.success? && id.strip == BUNDLE_ID
  end

  def check_signature(path)
    abort 'Signature check failed.' unless system('/usr/bin/codesign', '--verify', '--deep', '--strict', path)
    _out, err, status = Open3.capture3('/usr/bin/codesign', '--display', '--verbose=4', path)
    abort 'Signature inspection failed.' unless status.success?
    lines = err.lines.map(&:chomp)
    abort 'Unexpected bundle signature identity.' unless lines.include?("Identifier=#{BUNDLE_ID}")
    abort 'Unexpected code directory hash.' unless lines.include?("CDHash=#{CDHASH}")
    if NOTARIZED
      abort 'Expected Developer ID signature.' unless lines.any? { |l| l.start_with?('Authority=Developer ID Application:') }
    end
  end

  def check_existing(dirs)
    copies = dirs.map { |d| File.join(d, APP) }.select { |p| present?(p) }
    abort 'Multiple copies of Cielon Community found. Keep one copy before updating.' if copies.length > 1
    path = copies.first
    return unless path
    check_bundle(path)
    processes, ok = Open3.capture2('/bin/ps', '-axww', '-o', 'comm=')
    abort 'Could not check for a running app.' unless ok.success?
    gui = File.join(path, 'Contents/MacOS/cielon')
    if processes.lines.any? { |line| File.identical?(gui, line.chomp) }
      abort 'Quit Cielon Community with Command-Q, then retry.'
    end
    [path, File.stat(path).ino]
  end

  def publish(app, dir, dirs, existing)
    target = File.join(dir, APP)
    abort 'The installation changed during download.' unless check_existing(dirs) == existing
    if existing
      previous = existing.first
      backup = File.join(Dir.mktmpdir('.cielon-community-backup-', dir), File.basename(previous) + '.backup')
      puts "Backup saved at #{backup}"
      File.rename(previous, backup)
    end
    begin
      abort 'An existing copy was left unchanged.' if present?(target)
      File.rename(app, target)
      installed = true
    ensure
      File.rename(backup, previous) if backup && !installed && !present?(previous)
    end
    target
  end

  def install(file, dir, dirs, existing)
    abort 'Checksum mismatch. Installation stopped.' unless Digest::SHA256.file(file).hexdigest == SHA
    mount = File.join(File.dirname(file), 'mount')
    Dir.mkdir(mount)
    abort 'Unable to mount disk image.' unless system('/usr/bin/hdiutil', 'attach', '-readonly',
      '-nobrowse', '-quiet', '-mountpoint', mount, file)
    begin
      Dir.mktmpdir('.cielon-community-', dir) do |stage|
        app = File.join(stage, APP)
        abort 'Copy failed.' unless system('/usr/bin/ditto', File.join(mount, APP), app)
        check_bundle(app)
        check_signature(app)
        gui = File.join(app, 'Contents/MacOS/cielon')
        abort 'Package check failed.' unless system(gui, '--verify-package')
        version, ok = Open3.capture2(gui, '--version')
        abort 'Unexpected Cielon Community version.' unless ok.success? && version.strip == "cielon #{VERSION}"
        publish(app, dir, dirs, existing)
      end
    ensure
      warn 'Please eject the Cielon Community disk image in Finder.' unless system('/usr/bin/hdiutil', 'detach', '-quiet', mount)
    end
  end

  def main
    abort 'Run without sudo.' if Process.uid.zero?
    unless RUBY_PLATFORM.include?('darwin') && \`/usr/sbin/sysctl -n hw.optional.arm64\`.strip == '1' &&
           \`/usr/bin/sw_vers -productVersion\`.to_i >= 13
      abort 'Cielon Community requires Apple Silicon and macOS 13 or later.'
    end
    dirs = ['/Applications', File.expand_path('~/Applications')]
    abort 'Expected --replace or no arguments.' unless ARGV.empty? || ARGV == ['--replace']
    existing = check_existing(dirs)
    abort 'Already installed. Use --replace to update.' if existing && ARGV.empty?
    dir = existing ? File.dirname(existing.first) : (File.writable?(dirs.first) ? dirs.first : dirs.last)
    abort 'The application folder is not writable.' if File.exist?(dir) && !File.writable?(dir)
    signing_note = NOTARIZED ? 'Developer ID signed and notarized.' : 'ad hoc signed and not notarized by Apple.'
    puts "Installing Cielon Community #{VERSION} in #{dir}. This build is #{signing_note}"
    FileUtils.mkdir_p(dir)
    path = Dir.mktmpdir('cielon-community-install-') do |tmp|
      file = File.join(tmp, 'Cielon-Community.dmg')
      download(file)
      install(file, dir, dirs, existing)
    end
    puts "Installed #{path}. Continue in local mode to connect your coding agents — no Cielon account required."
    warn 'Open the app from Finder.' unless system('/usr/bin/open', path)
  end
end

CielonCommunity.main if __FILE__ == $PROGRAM_NAME
`

export function renderCommunityInstaller(release) {
  const rendered = TEMPLATE
    .replaceAll('__BUNDLE_ID__', communityBundleId)
    .replaceAll('__VERSION__', release.version)
    .replaceAll('__SHA__', release.dmgSha256)
    .replaceAll('__CDHASH__', release.cdhash)
    .replaceAll('__SIZE_MIB__', String(release.dmgMiB))
    .replaceAll('__DOWNLOAD_URL__', release.dmgUrl)
    .replaceAll('__NOTARIZED__', release.notarized ? 'true' : 'false')
  const leftover = (rendered.match(/__[A-Z0-9_]+__/g) || []).filter((token) => token !== '__FILE__')
  if (leftover.length > 0) {
    throw new Error(`Unreplaced template token(s): ${leftover.join(', ')}`)
  }
  return rendered
}
