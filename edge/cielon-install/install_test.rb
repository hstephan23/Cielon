require 'minitest/autorun'
require 'tempfile'

install_path = File.expand_path('install.rb', __dir__)
if File.exist?(install_path)
  require_relative 'install'
else
  template = File.read(File.expand_path('install.rb.template', __dir__))
  rendered = template
    .gsub('__VERSION__', '0.3.99')
    .gsub('__SHA__', 'c' * 64)
    .gsub('__SIZE_MIB__', '95')
    .gsub('__DOWNLOAD_URL__', 'https://install.example.invalid/macos')
    .gsub('__WORKOS_CLIENT_ID__', 'client_test')
    .gsub('__BUNDLE_ID__', 'dev.cielon.selfhost')
    .gsub('__CALLBACK_PORT__', '27642')
  tmp = Tempfile.new(['install', '.rb'])
  tmp.write(rendered)
  tmp.close
  require tmp.path
  at_exit { tmp.unlink }
end

class InstallerTest < Minitest::Test
  def setup
    @dir = Dir.mktmpdir('cielon-test-')
    @dirs = [@dir, File.join(@dir, 'other')]
    @legacy = File.join(@dir, Cielon::LEGACY)
    @target = File.join(@dir, Cielon::APP)
    @standard = File.join(@dir, 'Zeron.app')
    Dir.mkdir(@standard)
  end

  def teardown
    FileUtils.remove_entry(@dir)
  end

  def make_bundle(path, id = Cielon::BUNDLE_ID)
    FileUtils.mkdir_p(File.join(path, 'Contents'))
    File.write(File.join(path, 'Contents/Info.plist'),
      "<plist version=\"1.0\"><dict><key>CFBundleIdentifier</key><string>#{id}</string></dict></plist>")
  end

  def test_callback_checks_state
    %w[incorrect correct].each do |state|
      client, server = UNIXSocket.pair
      client.write("GET /callback?state=#{state}&code=abc%2B123 HTTP/1.1\r\n")
      value = Cielon.callback(server, 'correct')
      state == 'correct' ? assert_equal('abc+123', value) : assert_nil(value)
      refute_includes client.read, 'abc'
      client.close
    end
  end

  def test_unknown_or_multiple_targets
    capture_io do
      make_bundle(@target, 'other.id')
      assert_raises(SystemExit) { Cielon.check_existing(@dirs) }
      make_bundle(@target)
      make_bundle(@legacy)
      assert_raises(SystemExit) { Cielon.check_existing(@dirs) }
    end
  end

  def test_changed_target_is_left_alone
    make_bundle(@legacy)
    existing = Cielon.check_existing(@dirs)
    File.rename(@legacy, @target)
    capture_io { assert_raises(SystemExit) { Cielon.publish('missing', @dir, @dirs, existing) } }
    assert File.directory?(@target)
  end

  def test_failed_swap_restores_legacy
    make_bundle(@legacy)
    existing = Cielon.check_existing(@dirs)
    capture_io do
      assert_raises(Errno::ENOENT) { Cielon.publish(File.join(@dir, 'missing'), @dir, @dirs, existing) }
    end
    assert_equal existing, Cielon.check_existing(@dirs)
  end

  def test_checksum_failure
    file = File.join(@dir, 'bad.dmg')
    File.write(file, 'invalid')
    capture_io { assert_raises(SystemExit) { Cielon.install(file, @dir, @dirs, nil) } }
    refute File.exist?(@target)
  end

  def test_install_and_upgrade
    skip 'Set CIELON_DMG for a full install test' unless ENV['CIELON_DMG']
    [nil, @legacy, @target].each do |source|
      File.rename(@target, @legacy) if source == @legacy
      existing = Cielon.check_existing(@dirs)
      assert_equal [source].compact, Array(existing).take(1)
      Dir.mktmpdir do |tmp|
        dmg = File.join(tmp, 'test.dmg')
        FileUtils.cp(ENV.fetch('CIELON_DMG'), dmg)
        assert_equal @target, Cielon.install(dmg, @dir, @dirs, existing)
      end
      assert File.executable?(File.join(@target, 'Contents/MacOS/cielon'))
      assert File.directory?(@standard)
      refute File.exist?(@legacy)
      next unless source
      backups = Dir.glob(File.join(@dir, '.cielon-backup-*', File.basename(source) + '.backup'))
      assert_equal [existing.last], backups.map { |p| File.stat(p).ino }
    end
  end
end
