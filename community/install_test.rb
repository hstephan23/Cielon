require 'minitest/autorun'
require 'open3'
require 'tempfile'

root = File.expand_path('..', __dir__)
rendered, err, status = Open3.capture3(
  'node', '--input-type=module', '-e', <<~JS, chdir: root
    import { renderCommunityInstaller } from './apps/cielon-site/community/install.mjs'
    import { communityAssetUrls } from './apps/cielon-site/community/release.mjs'
    const version = process.env.CIELON_TEST_VERSION || '0.1.0'
    const dmgSha256 = process.env.CIELON_TEST_SHA || 'c'.repeat(64)
    const cdhash = process.env.CIELON_TEST_CDHASH || 'd'.repeat(40)
    const notarized = process.env.CIELON_TEST_NOTARIZED === '1'
    process.stdout.write(renderCommunityInstaller({
      version,
      dmgSha256,
      cdhash,
      dmgMiB: 90,
      notarized,
      ...communityAssetUrls(version),
    }))
  JS
)
abort "Failed to render Community installer: #{err}" unless status.success?

tmp_script = Tempfile.new(['community-install', '.rb'])
tmp_script.write(rendered)
tmp_script.close
require tmp_script.path
at_exit { tmp_script.unlink }

class CommunityInstallerTest < Minitest::Test
  def setup
    @dir = Dir.mktmpdir('cielon-community-test-')
    @dirs = [@dir, File.join(@dir, 'other')]
    @target = File.join(@dir, CielonCommunity::APP)
    @team = File.join(@dir, 'Cielon.app')
    @zeron = File.join(@dir, 'Zeron.app')
    Dir.mkdir(@team)
    Dir.mkdir(@zeron)
  end

  def teardown
    FileUtils.remove_entry(@dir)
  end

  def make_bundle(path, id = CielonCommunity::BUNDLE_ID)
    FileUtils.mkdir_p(File.join(path, 'Contents'))
    File.write(File.join(path, 'Contents/Info.plist'),
      "<plist version=\"1.0\"><dict><key>CFBundleIdentifier</key><string>#{id}</string></dict></plist>")
  end

  def test_unknown_or_multiple_targets_are_rejected
    capture_io do
      make_bundle(@target, 'dev.cielon.selfhost')
      assert_raises(SystemExit) { CielonCommunity.check_existing(@dirs) }
      make_bundle(@target)
      make_bundle(File.join(@dirs.last, CielonCommunity::APP))
      assert_raises(SystemExit) { CielonCommunity.check_existing(@dirs) }
    end
  end

  def test_changed_target_is_left_alone
    make_bundle(@target)
    existing = CielonCommunity.check_existing(@dirs)
    FileUtils.rm_rf(@target)
    make_bundle(@target)
    capture_io { assert_raises(SystemExit) { CielonCommunity.publish('missing', @dir, @dirs, existing) } }
    assert File.directory?(@target)
  end

  def test_failed_swap_restores_previous_copy
    make_bundle(@target)
    existing = CielonCommunity.check_existing(@dirs)
    capture_io do
      assert_raises(Errno::ENOENT) { CielonCommunity.publish(File.join(@dir, 'missing'), @dir, @dirs, existing) }
    end
    assert_equal existing, CielonCommunity.check_existing(@dirs)
  end

  def test_checksum_failure_leaves_apps_untouched
    file = File.join(@dir, 'bad.dmg')
    File.write(file, 'invalid')
    capture_io { assert_raises(SystemExit) { CielonCommunity.install(file, @dir, @dirs, nil) } }
    refute File.exist?(@target)
    assert File.directory?(@team)
    assert File.directory?(@zeron)
  end

  def test_install_and_upgrade_keeps_team_and_zeron_untouched
    skip 'Set CIELON_DMG for a full install test' unless ENV['CIELON_DMG']
    [nil, @target].each do |source|
      existing = CielonCommunity.check_existing(@dirs)
      assert_equal [source].compact, Array(existing).take(1)
      Dir.mktmpdir do |tmp|
        dmg = File.join(tmp, 'test.dmg')
        FileUtils.cp(ENV.fetch('CIELON_DMG'), dmg)
        assert_equal @target, CielonCommunity.install(dmg, @dir, @dirs, existing)
      end
      assert File.executable?(File.join(@target, 'Contents/MacOS/cielon'))
      assert File.directory?(@team)
      assert File.directory?(@zeron)
      next unless source
      backups = Dir.glob(File.join(@dir, '.cielon-community-backup-*', File.basename(source) + '.backup'))
      assert_equal [existing.last], backups.map { |p| File.stat(p).ino }
    end
  end
end
