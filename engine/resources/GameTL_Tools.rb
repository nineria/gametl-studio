# GameTL_Tools - @MARKER@ (F8). Turn them off on GameTL's Play page.
# Written for GameTL Studio. F8 opens the panel (the game waits while it is open), F6 changes the game speed and
# holding Ctrl speeds the game up. Every hook is guarded: a tool error shows in the panel and never stops the game.
unless $gametl_tools
$gametl_tools = true

module GameTL
  TABS = ["Main", "Battle", "Party", "Items", "Weapons", "Armor", "Switches", "Variables", "Maps", "Events",
          "Menus", "Fixes"]
  MAX_SPEED = 5
  HOLD_SPEED = 4
  Row = Struct.new(:label, :value, :change, :ok, :lock)

  class Need < StandardError
  end

  @flags = {}
  @locks = { :item => {}, :weapon => {}, :armor => {}, :switch => {}, :variable => {} }
  @speed = 1
  @frame = 0
  @tab = 0
  @pending = nil
  @message = ""
  @panel_open = false
  @note = nil
  @note_text = ""
  @note_drawn = nil
  @note_time = 0
  @spots = nil

  class << self
    attr_accessor :speed, :tab, :message
    attr_reader :locks

    # ---- helpers
    def on?(key)
      @flags[key] ? true : false
    end

    def toggle(key)
      @flags[key] = !@flags[key]
    end

    def onoff(v)
      v ? "ON" : "OFF"
    end

    def klass(name)
      Object.const_defined?(name) ? Object.const_get(name) : nil
    end

    def safe(default = nil)
      yield
    rescue Need => e
      @message = e.message
      se(:buzzer)
      default
    rescue StandardError => e
      @message = ("Tool error: " + e.message.to_s)[0, 160]
      notice(@message)
      default
    end

    def text(x)
      safe("?") { x.respond_to?(:call) ? x.call.to_s : x.to_s }
    end

    def se(kind)
      Sound.send("play_" + kind.to_s)
    rescue StandardError
      nil
    end

    # replace a method with body(original, *args); the game keeps working when the method doesn't exist
    def hook(cls, name, &body)
      return false unless cls
      priv = cls.private_method_defined?(name)
      return false unless priv || cls.method_defined?(name)
      old = cls.instance_method(name)
      cls.send(:define_method, name) { |*args| instance_exec(old.bind(self), *args, &body) }
      cls.send(:private, name) if priv
      true
    end

    def scene_is?(name)
      c = klass(name)
      c ? SceneManager.scene_is?(c) : false
    end

    def on_map?
      scene_is?("Scene_Map")
    end

    def in_battle?
      scene_is?("Scene_Battle")
    end

    def in_game?
      $game_party && $game_map && $game_map.map_id.to_i > 0 && !scene_is?("Scene_Title") &&
        !$game_party.all_members.empty?
    end

    def game!
      raise Need, "Start or load a game first." unless in_game?
    end

    def map!
      game!
      raise Need, "Only on the map (not in a battle or a menu)." unless on_map?
    end

    def battle!
      raise Need, "Only in a battle." unless in_battle?
    end

    # ---- every frame
    def skip_draw?
      return false if @panel_open
      n = @speed
      n = HOLD_SPEED if n < HOLD_SPEED && Input.press?(:CTRL)
      return false if n <= 1
      @frame += 1
      @frame % n != 0
    end

    def after_frame(scene)
      safe do
        apply_locks
        refill if on?(:god)
        update_notice
        if Input.trigger?(:F6)
          @speed = @speed % MAX_SPEED + 1
          notice("Game speed x" + @speed.to_s)
        end
        open_panel if Input.trigger?(:F8) && !@panel_open
        run_pending(scene)
      end
    end

    def apply_locks
      return unless $game_party && $game_switches && $game_variables
      [[:item, $data_items], [:weapon, $data_weapons], [:armor, $data_armors]].each do |kind, data|
        @locks[kind].each do |id, n|
          it = data[id]
          next unless it
          have = $game_party.item_number(it)
          $game_party.gain_item(it, n - have) if have != n
        end
      end
      @locks[:switch].each { |id, v| $game_switches[id] = v if $game_switches[id] != v }
      @locks[:variable].each { |id, v| $game_variables[id] = v if $game_variables[id] != v }
    end

    def refill
      return unless $game_party
      $game_party.all_members.each do |a|
        a.hp = a.mhp if a.hp < a.mhp
        a.mp = a.mmp if a.mp < a.mmp
        a.tp = a.max_tp if a.tp < a.max_tp
      end
    end

    def notice(text)
      @note_text = text.to_s
      @note_time = 150
    end

    def update_notice
      if @note_time > 0
        @note_time -= 1
        if @note.nil? || @note.disposed? || @note.bitmap.nil? || @note.bitmap.disposed?
          @note = Sprite.new
          @note.z = 10001
          @note.bitmap = Bitmap.new(Graphics.width, 28)
          @note_drawn = nil
        end
        if @note_drawn != @note_text
          b = @note.bitmap
          b.clear
          b.fill_rect(0, 0, b.width, b.height, Color.new(0, 0, 0, 170))
          b.font.size = 18
          b.draw_text(8, 0, b.width - 16, b.height, @note_text)
          @note_drawn = @note_text
        end
        @note.visible = true
        @note.opacity = [@note_time * 8, 255].min
      elsif @note && !@note.disposed?
        @note.visible = false
      end
    end

    # ---- the panel: a window over the current screen, the game waits while it is open
    def open_panel
      @panel_open = true
      @message = ""
      win = nil
      win = Window_GameTL_Tools.new
      until win.done?
        Graphics.update
        Input.update
        break unless safe(false) { win.update; true }
      end
    ensure
      win.dispose if win && !win.disposed?
      @panel_open = false
      Input.update
    end

    def later(*act)
      @pending = act
    end

    def run_pending(scene)
      act = @pending
      return unless act
      @pending = nil
      case act[0]
      when :scene
        SceneManager.call(act[1])
      when :shop
        SceneManager.call(Scene_Shop)
        SceneManager.scene.prepare(act[1], false)
      when :teleport
        $game_player.reserve_transfer(act[1], act[2], act[3], $game_player.direction) if on_map?
      when :win, :escape, :lose
        battle_end(scene, act[0]) if in_battle?
      end
    end

    def battle_end(scene, how)
      [:@party_command_window, :@actor_command_window].each do |v|
        w = scene.instance_variable_get(v)
        next unless w && !w.disposed?
        w.deactivate
        w.close
      end
      [:@skill_window, :@item_window, :@actor_window, :@enemy_window].each do |v|
        w = scene.instance_variable_get(v)
        next unless w && !w.disposed?
        w.deactivate
        w.hide
      end
      case how
      when :win
        $game_troop.members.each do |e|
          next unless e.alive?
          e.hp = 0
          if e.dead?
            e.perform_collapse_effect
          else
            e.hide                        # can't die (immortal bosses): it leaves the battle instead
          end
        end
        BattleManager.judge_win_loss
      when :escape
        BattleManager.process_abort
      when :lose
        BattleManager.process_defeat
      end
    end

    # ---- what the rows do
    def recover_party
      game!
      $game_party.all_members.each { |a| a.recover_all }
      @message = "The party is fully recovered."
    end

    def set_level(a, lv)
      a.change_level([[lv, 1].max, a.max_level].min, false)
    end

    def next_class(a, d)
      ids = $data_classes.compact.reject { |c| c.name.to_s.empty? }.map { |c| c.id }
      return if ids.empty?
      i = ids.index(a.class_id) || 0
      a.change_class(ids[(i + (d > 0 ? 1 : -1)) % ids.size], true)
    end

    def next_equip(a, slot, d)
      etype = a.equip_slots[slot]
      data = etype == 0 ? $data_weapons : $data_armors
      list = [nil] + data.compact.select { |it| it.etype_id == etype && !it.name.to_s.empty? && a.equippable?(it) }
      cur = list.index(a.equips[slot]) || 0
      a.force_change_equip(slot, list[(cur + (d > 0 ? 1 : -1)) % list.size])
    end

    def toggle_member(id)
      a = $game_actors[id]
      if $game_party.all_members.include?(a)
        raise Need, "The party needs at least one member." if $game_party.all_members.size <= 1
        $game_party.remove_actor(id)
      else
        $game_party.add_actor(id)
      end
    end

    def count_text(kind, it)
      s = "x" + $game_party.item_number(it).to_s
      @locks[kind].key?(it.id) ? s + " (locked)" : s
    end

    def add_item(kind, it, d)
      $game_party.gain_item(it, d)
      @locks[kind][it.id] = $game_party.item_number(it) if @locks[kind].key?(it.id)
    end

    def lock(kind, id, value)
      if @locks[kind].key?(id)
        @locks[kind].delete(id)
        @message = "Unlocked."
      else
        @locks[kind][id] = value
        @message = "Locked: it keeps this value."
      end
    end

    def locked_text(kind, id, s)
      @locks[kind].key?(id) ? s + " (locked)" : s
    end

    def flip_switch(id)
      v = !$game_switches[id]
      $game_switches[id] = v
      @locks[:switch][id] = v if @locks[:switch].key?(id)
    end

    def change_variable(id, d)
      v = $game_variables[id]
      raise Need, "This variable doesn't hold a number." unless v.is_a?(Numeric)
      set_variable(id, v + d)
    end

    def set_variable(id, v)
      $game_variables[id] = v
      @locks[:variable][id] = v if @locks[:variable].key?(id)
    end

    def variable_text(id)
      v = $game_variables[id]
      locked_text(:variable, id, v.is_a?(Numeric) ? v.to_s : v.inspect[0, 24])
    end

    def self_switch(id, k)
      key = [$game_map.map_id, id, k]
      $game_self_switches[key] = !$game_self_switches[key]
    end

    def self_text(id)
      on = ["A", "B", "C", "D"].select { |k| $game_self_switches[[$game_map.map_id, id, k]] }
      on.empty? ? "-" : on.join(" ")
    end

    def spots
      return @spots if @spots
      @spots = {}
      $data_mapinfos.keys.sort.each do |id|
        map = (load_data(sprintf("Data/Map%03d.rvdata2", id)) rescue nil)
        next unless map
        map.events.each_value do |ev|
          ev.pages.each do |pg|
            pg.list.each do |c|
              next unless c.code == 201 && c.parameters[0] == 0
              @spots[c.parameters[1]] ||= [c.parameters[2], c.parameters[3]]
            end
          end
        end
      end
      @spots
    end

    # where a teleport lands: the game's start, else where the game's own doors lead, else the middle of the map
    def spot(id)
      return [$data_system.start_x, $data_system.start_y] if id == $data_system.start_map_id
      return spots[id] if spots[id]
      map = (load_data(sprintf("Data/Map%03d.rvdata2", id)) rescue nil)
      map ? [map.width / 2, map.height / 2] : [0, 0]
    end

    def unstick
      game!
      (in_battle? ? $game_troop.interpreter : $game_map.interpreter).clear
      $game_message.clear
      $game_map.events.each_value { |e| e.unlock if e.respond_to?(:unlock) }
      $game_map.need_refresh = true
      $game_player.instance_variable_set(:@move_route_forcing, false)
      @message = "The running event was stopped."
    end

    def shop_goods
      goods = []
      [[0, $data_items], [1, $data_weapons], [2, $data_armors]].each do |type, data|
        data.compact.each { |it| goods << [type, it.id, 0, 0] unless it.name.to_s.empty? }
      end
      goods
    end
  end
end

class Window_GameTL_Tools < Window_Base
  HELP = "Q/W tab   Left/Right change (Shift x10, Ctrl x100)   Enter select   S lock   Esc back"

  def initialize
    super(0, 0, Graphics.width, Graphics.height)
    self.z = 10000
    self.back_opacity = 235
    @stack = []
    @done = false
    @tick = 0
    open_tab(GameTL.tab)
  end

  def done?
    @done
  end

  def page_size
    [contents_height / line_height - 2, 1].max
  end

  def open_tab(i)
    GameTL.tab = i % GameTL::TABS.size
    @stack = []
    show_rows(GameTL::TABS[GameTL.tab], GameTL.safe([]) { rows_for(GameTL::TABS[GameTL.tab]) })
  end

  def show_rows(title, rows)
    @title = title
    @rows = rows || []
    @index = 0
    @top = 0
    refresh
  end

  def push(title, rows)
    @stack.push([@title, @rows, @index, @top])
    show_rows(title, rows)
  end

  def back
    @title, @rows, @index, @top = @stack.pop
    refresh
  end

  def close_with(*act)
    GameTL.later(*act) unless act.empty?
    @done = true
  end

  def move_cursor(d)
    n = @rows.size
    return if n == 0
    @index = d.abs == 1 ? (@index + d) % n : [[@index + d, 0].max, n - 1].min
    @top = @index if @index < @top
    @top = @index - page_size + 1 if @index >= @top + page_size
    GameTL.se(:cursor)
  end

  def update
    super
    if Input.trigger?(:B) || Input.trigger?(:F8)
      GameTL.se(:cancel)
      if @stack.empty? || Input.trigger?(:F8)
        @done = true
      else
        back
      end
      return
    end
    step = Input.press?(:CTRL) ? 100 : (Input.press?(:A) ? 10 : 1)
    row = @rows[@index]
    acted = true
    if @stack.empty? && Input.repeat?(:L)
      open_tab(GameTL.tab - 1)
    elsif @stack.empty? && Input.repeat?(:R)
      open_tab(GameTL.tab + 1)
    elsif Input.repeat?(:UP)
      move_cursor(Input.press?(:A) ? -page_size : -1)
    elsif Input.repeat?(:DOWN)
      move_cursor(Input.press?(:A) ? page_size : 1)
    elsif row && row.change && Input.repeat?(:LEFT)
      GameTL.safe { row.change.call(-step) }
    elsif row && row.change && Input.repeat?(:RIGHT)
      GameTL.safe { row.change.call(step) }
    elsif row && row.ok && Input.trigger?(:C)
      GameTL.se(:ok)
      GameTL.safe { row.ok.call }
    elsif row && row.lock && Input.trigger?(:Y)
      GameTL.se(:ok)
      GameTL.safe { row.lock.call }
    else
      acted = false
    end
    @tick += 1
    refresh if !@done && (acted || @tick % 20 == 0)
  end

  def refresh
    contents.clear
    lh = line_height
    w = contents_width
    draw_title
    if @rows.empty?
      change_color(normal_color, false)
      draw_text(4, lh, w - 8, lh, GameTL.in_game? ? "Nothing here." : "Start or load a game first.")
    end
    page_size.times do |i|
      row = @rows[@top + i]
      break unless row
      y = (i + 1) * lh
      value = row.value ? GameTL.text(row.value) : ""
      vw = value.empty? ? 0 : [w / 2, text_size(value).width + 8].min
      change_color(normal_color, (row.change || row.ok || row.lock) ? true : false)
      draw_text(4, y, w - 8 - vw, lh, GameTL.text(row.label))
      change_color(system_color)
      draw_text(w - vw - 4, y, vw, lh, value, 2) unless value.empty?
    end
    if @rows.empty?
      cursor_rect.empty
    else
      cursor_rect.set(0, (@index - @top + 1) * lh, w, lh)
    end
    contents.font.size = 15
    change_color(GameTL.message.empty? ? normal_color : crisis_color, GameTL.message.empty? ? false : true)
    draw_text(4, contents_height - lh, w - 8, lh, GameTL.message.empty? ? HELP : GameTL.message)
    reset_font_settings
  end

  def draw_title
    lh = line_height
    w = contents_width
    t = GameTL::TABS
    if @stack.empty?
      change_color(normal_color, false)
      draw_text(4, 0, w / 3, lh, "< Q  " + t[(GameTL.tab - 1) % t.size])
      draw_text(w - w / 3 - 4, 0, w / 3, lh, t[(GameTL.tab + 1) % t.size] + "  W >", 2)
      change_color(system_color)
      draw_text(0, 0, w, lh, t[GameTL.tab] + "  (" + (GameTL.tab + 1).to_s + "/" + t.size.to_s + ")", 1)
    else
      change_color(system_color)
      draw_text(4, 0, w - 8, lh, @stack.map { |s| s[0] }.join(" > ") + " > " + @title + "   (Esc: back)")
    end
  end

  # ---- rows
  def row(label, value = nil, change = nil, ok = nil, lock = nil)
    GameTL::Row.new(label, value, change, ok, lock)
  end

  def action(label, value = nil, &blk)
    GameTL::Row.new(label, value, nil, blk, nil)
  end

  def flag(label, key)
    row(label, lambda { GameTL.onoff(GameTL.on?(key)) }, lambda { |d| GameTL.toggle(key) },
        lambda { GameTL.toggle(key) })
  end

  def rows_for(name)
    case name
    when "Main" then main_rows
    when "Battle" then battle_rows
    when "Party" then party_rows
    when "Items" then item_rows(:item, $data_items)
    when "Weapons" then item_rows(:weapon, $data_weapons)
    when "Armor" then item_rows(:armor, $data_armors)
    when "Switches" then switch_rows
    when "Variables" then variable_rows
    when "Maps" then map_rows
    when "Events" then event_rows
    when "Menus" then menu_rows
    when "Fixes" then fix_rows
    else []
    end
  end

  def main_rows
    [row("Game speed (F6; hold Ctrl to speed up)", lambda { "x" + GameTL.speed.to_s },
         lambda { |d| GameTL.speed = [[GameTL.speed + (d > 0 ? 1 : -1), 1].max, GameTL::MAX_SPEED].min },
         lambda { GameTL.speed = GameTL.speed % GameTL::MAX_SPEED + 1 }),
     flag("God mode (HP, MP and TP stay full)", :god),
     flag("Walk through walls", :through),
     flag("No random battles", :no_battles),
     flag("Always run (hold Shift to walk)", :run),
     flag("Instant text", :fast_text),
     row("Gold (Enter: the most)", lambda { GameTL.in_game? ? $game_party.gold.to_s : "-" },
         lambda { |d| GameTL.game!; $game_party.gain_gold(d * 100) },
         lambda { GameTL.game!; $game_party.gain_gold($game_party.max_gold) }),
     action("Recover the party (HP, MP, states)") { GameTL.recover_party }]
  end

  def battle_rows
    [action("Win now") { GameTL.battle!; close_with(:win) },
     action("Escape now") { GameTL.battle!; close_with(:escape) },
     action("Lose now (game over unless the battle allows losing)") { GameTL.battle!; close_with(:lose) },
     action("Enemies to 1 HP") {
       GameTL.battle!
       $game_troop.alive_members.each { |e| e.hp = 1 }
       GameTL.message = "Every enemy has 1 HP."
     },
     flag("One-hit kills", :one_hit),
     flag("God mode (HP, MP and TP stay full)", :god),
     action("Recover the party (HP, MP, states)") { GameTL.recover_party }]
  end

  def party_rows
    return [] unless GameTL.in_game?
    rows = $game_party.all_members.map do |a|
      row(lambda { a.name }, lambda { "Lv " + a.level.to_s + "  HP " + a.hp.to_s + "/" + a.mhp.to_s },
          lambda { |d| GameTL.set_level(a, a.level + d) }, lambda { push(a.name, actor_rows(a)) })
    end
    rows << action("Add or remove party members") { push("Members", member_rows) }
    rows
  end

  def actor_rows(a)
    rows = [row("Level (Enter: the highest)", lambda { a.level }, lambda { |d| GameTL.set_level(a, a.level + d) },
                lambda { GameTL.set_level(a, a.max_level) }),
            row("Experience (x100)", lambda { a.exp }, lambda { |d| a.change_exp([a.exp + d * 100, 0].max, false) }),
            row("Class", lambda { a.class.name }, lambda { |d| GameTL.next_class(a, d) })]
    8.times do |i|
      rows << row(Vocab.param(i), lambda { a.param(i) }, lambda { |d| a.add_param(i, d) })
    end
    a.equip_slots.each_with_index do |etype, slot|
      rows << row(lambda { Vocab.etype(etype) }, lambda { (it = a.equips[slot]) ? it.name : "-" },
                  lambda { |d| GameTL.next_equip(a, slot, d) })
    end
    rows << action("Recover (HP, MP, states)") { a.recover_all }
    rows << action("Learn this class's skills") {
      a.class.learnings.each { |l| a.learn_skill(l.skill_id) }
      GameTL.message = a.name + " knows every skill of the class."
    }
    rows << action("Learn every skill in the game") {
      $data_skills.each { |s| a.learn_skill(s.id) if s && !s.name.to_s.empty? }
      GameTL.message = a.name + " knows every skill."
    }
    rows
  end

  def member_rows
    $data_actors.compact.reject { |d| d.name.to_s.empty? }.map do |d|
      row(lambda { d.id.to_s + ": " + $game_actors[d.id].name },
          lambda { $game_party.all_members.include?($game_actors[d.id]) ? "in the party" : "-" },
          lambda { |x| GameTL.toggle_member(d.id) }, lambda { GameTL.toggle_member(d.id) })
    end
  end

  def item_rows(kind, data)
    return [] unless GameTL.in_game?
    data.compact.reject { |it| it.name.to_s.strip.empty? }.map do |it|
      key = it.respond_to?(:key_item?) && it.key_item?
      row(key ? it.name + " (key item)" : it.name, lambda { GameTL.count_text(kind, it) },
          lambda { |d| GameTL.add_item(kind, it, d) },
          lambda { GameTL.add_item(kind, it, $game_party.max_item_number(it)) },
          lambda { GameTL.lock(kind, it.id, $game_party.item_number(it)) })
    end
  end

  def switch_rows
    return [] unless GameTL.in_game?
    (1...$data_system.switches.size).map do |id|
      row(sprintf("%04d %s", id, $data_system.switches[id].to_s),
          lambda { GameTL.locked_text(:switch, id, GameTL.onoff($game_switches[id])) },
          lambda { |d| GameTL.flip_switch(id) }, lambda { GameTL.flip_switch(id) },
          lambda { GameTL.lock(:switch, id, $game_switches[id]) })
    end
  end

  def variable_rows
    return [] unless GameTL.in_game?
    (1...$data_system.variables.size).map do |id|
      row(sprintf("%04d %s", id, $data_system.variables[id].to_s), lambda { GameTL.variable_text(id) },
          lambda { |d| GameTL.change_variable(id, d) }, lambda { GameTL.set_variable(id, 0) },
          lambda { GameTL.lock(:variable, id, $game_variables[id]) })
    end
  end

  def map_rows
    return [] unless GameTL.in_game?
    infos = $data_mapinfos
    infos.keys.sort_by { |id| infos[id].order }.map do |id|
      depth = 0
      parent = infos[id].parent_id
      while infos[parent] && depth < 8
        depth += 1
        parent = infos[parent].parent_id
      end
      row(("  " * depth) + sprintf("%03d %s", id, infos[id].name),
          lambda { $game_map.map_id == id ? "you are here" : "" }, nil,
          lambda { GameTL.map!; xy = GameTL.spot(id); close_with(:teleport, id, xy[0], xy[1]) })
    end
  end

  def event_rows
    return [] unless GameTL.in_game?
    rows = []
    if GameTL.on_map?
      $game_map.events.keys.sort.each do |id|
        ev = $game_map.events[id].instance_variable_get(:@event)
        rows << row("Self switches: event " + id.to_s + " " + (ev ? ev.name.to_s : ""),
                    lambda { GameTL.self_text(id) }, nil, lambda { push("Event " + id.to_s, self_rows(id)) })
      end
    end
    $data_common_events.compact.each do |ce|
      next if ce.name.to_s.empty?
      rows << action("Run common event " + ce.id.to_s + ": " + ce.name) {
        $game_temp.reserve_common_event(ce.id)
        close_with
      }
    end
    rows
  end

  def self_rows(id)
    ["A", "B", "C", "D"].map do |k|
      row("Self switch " + k, lambda { GameTL.onoff($game_self_switches[[$game_map.map_id, id, k]]) },
          lambda { |d| GameTL.self_switch(id, k) }, lambda { GameTL.self_switch(id, k) })
    end
  end

  def menu_rows
    [action("Save now") { GameTL.map!; close_with(:scene, Scene_Save) },
     action("Load a save") {
       raise GameTL::Need, "Only on the map or the title screen." unless GameTL.on_map? || GameTL.scene_is?("Scene_Title")
       close_with(:scene, Scene_Load)
     },
     action("Open the main menu") { GameTL.map!; close_with(:scene, Scene_Menu) },
     action("Open a shop that sells everything") { GameTL.map!; close_with(:shop, GameTL.shop_goods) },
     action("Open RPG Maker's debug screen") { GameTL.map!; close_with(:scene, Scene_Debug) },
     row("Allow saving", lambda { GameTL.in_game? ? GameTL.onoff(!$game_system.save_disabled) : "-" },
         lambda { |d| GameTL.game!; $game_system.save_disabled = !$game_system.save_disabled },
         lambda { GameTL.game!; $game_system.save_disabled = !$game_system.save_disabled }),
     row("Allow the menu", lambda { GameTL.in_game? ? GameTL.onoff(!$game_system.menu_disabled) : "-" },
         lambda { |d| GameTL.game!; $game_system.menu_disabled = !$game_system.menu_disabled },
         lambda { GameTL.game!; $game_system.menu_disabled = !$game_system.menu_disabled })]
  end

  def fix_rows
    [action("Stop the running event (a stuck game)") { GameTL.unstick; close_with },
     action("Clear screen effects (tint, flash, shake, weather, pictures)") {
       GameTL.game!
       (GameTL.in_battle? ? $game_troop.screen : $game_map.screen).clear
       GameTL.message = "Screen effects cleared."
     },
     action("Show the player again") {
       GameTL.game!
       $game_player.instance_variable_set(:@transparent, false)
       GameTL.message = "The player is visible."
     },
     flag("Skip missing pictures", :skip_pictures),
     flag("Skip missing sounds", :skip_sounds),
     flag("Skip script errors in events", :skip_scripts)]
  end
end

begin
  GameTL.hook(Graphics.singleton_class, :update) do |orig|
    if GameTL.skip_draw?
      Graphics.frame_count += 1
    else
      orig.call
    end
  end

  GameTL.hook(GameTL.klass("Scene_Base"), :update_basic) do |orig, *args|
    r = orig.call(*args)
    GameTL.after_frame(self)
    r
  end

  GameTL.hook(GameTL.klass("Game_Player"), :encounter) do |orig, *args|
    GameTL.on?(:no_battles) ? false : orig.call(*args)
  end

  GameTL.hook(GameTL.klass("Game_Player"), :debug_through?) do |orig, *args|
    GameTL.on?(:through) || orig.call(*args)
  end

  GameTL.hook(GameTL.klass("Game_Player"), :dash?) do |orig, *args|
    if GameTL.on?(:run) && !@move_route_forcing && !vehicle
      !Input.press?(:A)
    else
      orig.call(*args)
    end
  end

  GameTL.hook(GameTL.klass("Window_Message"), :update_show_fast) do |orig, *args|
    orig.call(*args)
    @show_fast = true if GameTL.on?(:fast_text)
  end

  GameTL.hook(GameTL.klass("Game_Battler"), :make_damage_value) do |orig, *args|
    orig.call(*args)
    user = args[0]
    r = @result
    if GameTL.on?(:god) && actor?
      r.hp_damage = 0 if r.hp_damage > 0
      r.mp_damage = 0 if r.mp_damage > 0
    elsif GameTL.on?(:one_hit) && enemy? && user && user.actor? && r.hp_damage > 0
      r.hp_damage = hp
    end
  end

  GameTL.hook(GameTL.klass("Game_Battler"), :add_state) do |orig, *args|
    orig.call(*args) unless GameTL.on?(:god) && actor? && args[0] == death_state_id
  end

  cache = GameTL.klass("Cache")
  GameTL.hook(cache && cache.singleton_class, :load_bitmap) do |orig, *args|
    begin
      orig.call(*args)
    rescue StandardError
      raise unless GameTL.on?(:skip_pictures)
      GameTL.notice("Missing picture skipped: " + args[0].to_s + args[1].to_s)
      Bitmap.new(32, 32)
    end
  end

  [:bgm_play, :bgs_play, :me_play, :se_play].each do |name|
    GameTL.hook(Audio.singleton_class, name) do |orig, *args|
      begin
        orig.call(*args)
      rescue StandardError
        raise unless GameTL.on?(:skip_sounds)
        GameTL.notice("Missing sound skipped: " + args[0].to_s)
        nil
      end
    end
  end

  GameTL.hook(GameTL.klass("Game_Interpreter"), :command_355) do |orig, *args|
    begin
      orig.call(*args)
    rescue StandardError, ScriptError => e
      raise unless GameTL.on?(:skip_scripts)
      GameTL.notice(("Script error skipped: " + e.message.to_s)[0, 120])
    end
  end
rescue StandardError => e
  GameTL.message = "GameTL tools: " + e.message.to_s
end

end
