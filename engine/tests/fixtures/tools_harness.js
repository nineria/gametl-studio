// Stand-ins for RPG Maker's game objects and a tiny DOM, then GameTL_Tools.js is loaded and exercised.
const fs = require("fs");
const store = {};
global.localStorage = { getItem: k => store[k] || null, setItem: (k, v) => { store[k] = v; } };
function El(tag) {
    this.tag = tag; this.style = {}; this.dataset = {}; this.listeners = {}; this.children = []; this.innerHTML = "";
}
El.prototype.addEventListener = function(ev, fn) { (this.listeners[ev] = this.listeners[ev] || []).push(fn); };
El.prototype.appendChild = function(c) { this.children.push(c); };
El.prototype.getBoundingClientRect = function() { return { left: 404, top: 12 }; };
const docListeners = {};
global.document = {
    body: new El("body"),
    createElement: tag => new El(tag),
    addEventListener: (ev, fn) => { (docListeners[ev] = docListeners[ev] || []).push(fn); },
    getElementById: () => null,
};
global.window = { addEventListener() {}, innerWidth: 816, innerHeight: 624 };

let updates = 0;
global.SceneManager = { _scene: {}, _nextScene: null, isCurrentSceneStarted: () => true,
    updateScene() { if (this._throwNext) { this._throwNext = false; throw new Error("boom"); } updates++; } };
global.Game_Battler = function() {};
Game_Battler.prototype.gainHp = function(v) { this.hp = Math.max(0, this.hp + v); };
global.Game_CharacterBase = function() {};
Game_CharacterBase.prototype.distancePerFrame = function() { return 0.0625; };
global.Game_Player = function() {};
Object.setPrototypeOf(Game_Player.prototype, Game_CharacterBase.prototype);
global.Game_Follower = function() {};
Object.setPrototypeOf(Game_Follower.prototype, Game_CharacterBase.prototype);
Game_Player.prototype.isThrough = function() { return false; };
Game_Player.prototype.canEncounter = function() { return true; };
global.Window_Message = function() {};
Window_Message.prototype.isTriggered = function() { return false; };
global.Scene_Map = function() {};
Scene_Map.prototype.update = function() {};
global.Input = { isPressed: () => false };
global.TouchInput = { isTriggered: () => false };

function Actor(name) { this._name = name; this.hp = 50; this.mhp = 100; this.mp = 5; this.mmp = 20; this.level = 3; }
Actor.prototype = Object.create(Game_Battler.prototype);
Actor.prototype.isActor = () => true;
Actor.prototype.isDead = function() { return this.hp <= 0; };
Actor.prototype.revive = function() { this.hp = 1; };
Actor.prototype.setHp = function(v) { this.hp = v; };
Actor.prototype.setMp = function(v) { this.mp = v; };
Actor.prototype.name = function() { return this._name; };
const hero = new Actor("Hero");
const vars = {}, sws = {};
global.$gameParty = { _gold: 10, members: () => [hero], gold() { return this._gold; }, gainGold(n) { this._gold += n; },
    numItems: () => 0, gainItem() {} };
global.$gameVariables = { value: i => vars[i] || 0, setValue: (i, v) => { vars[i] = v; } };
global.$gameSwitches = { value: i => !!sws[i], setValue: (i, v) => { sws[i] = v; } };
global.$gameMessage = { isBusy: () => false };
let battling = false, victory = false;
$gameParty.inBattle = () => battling;
function Enemy(hp) { this.hp = hp; this.dead = false; this.collapsed = false; }
Enemy.prototype.setHp = function(v) { this.hp = v; };
Enemy.prototype.isAlive = function() { return !this.dead; };
Enemy.prototype.deathStateId = () => 1;
Enemy.prototype.addState = function(id) { if (id === 1) { this.dead = true; this.hp = 0; } };
Enemy.prototype.performCollapse = function() { this.collapsed = true; };
const foes = [new Enemy(300), new Enemy(80)];
global.$gameTroop = { aliveMembers: () => foes.filter(e => e.isAlive()), isAllDead: () => foes.every(e => e.dead) };
global.BattleManager = { checkBattleEnd() { if ($gameTroop.isAllDead()) { victory = true; return true; } return false; } };
global.$dataSystem = { switches: ["", "Door open"], variables: ["", "Money owed", "Day"] };
global.$dataItems = [null]; global.$dataWeapons = [null]; global.$dataArmors = [null];
Enemy.prototype.isEnemy = () => true;
Enemy.prototype.name = () => "Slime";
Object.setPrototypeOf(Enemy.prototype, Game_Battler.prototype);
let animations = 0;
Game_Battler.prototype.startAnimation = function() { animations++; };
Game_Player.prototype.isDashButtonPressed = () => false;
global.Game_Map = function() {};
Game_Map.prototype.isDashDisabled = () => true;
global.Game_Actor = function() {};
Game_Actor.prototype.isEquipChangeOk = () => false;
global.Window_Command = function() {};
Window_Command.prototype.isCommandEnabled = () => false;
global.Window_ChoiceList = function() {};
Object.setPrototypeOf(Window_ChoiceList.prototype, Window_Command.prototype);
// a picture that fails to load
global.Bitmap = function(url) { this._url = url; this._loadingState = "requesting"; this.listeners = 0; };
Bitmap.prototype._onError = function() { this._loadingState = "error"; };
Bitmap.prototype._createCanvas = function(w, h) { this.width = w; this.height = h; };
Bitmap.prototype._callLoadListeners = function() { this.listeners++; };
// MV: a loader that retries twice, then stops the game
let gameStopped = false, resigned = 0;
global.ResourceHandler = { _defaultRetryInterval: [500, 1000], createLoader(url, retry, resign) {
    let n = 0;
    return () => { if (n < 2) { n++; retry(); } else { if (resign) resign(); gameStopped = true; } };
} };
global.AudioManager = { checkWebAudioError(a) { if (a && a.isError()) throw new Error("Failed to load: " + a._url); } };
global.Scene_Title = function() {};
global.Scene_Save = function() {};
let pushed = null, wentTo = null;
SceneManager.push = c => { pushed = c; };
SceneManager.goto = c => { wentTo = c; };
let defeated = false, aborted = false;
BattleManager.processDefeat = () => { defeated = true; };
BattleManager.processAbort = () => { aborted = true; };
$gameParty.performEscape = () => {};
global.SoundManager = { playEscape() {} };
// a map with a door (transfer event) and a running event
global.$dataMapInfos = [null, { id: 1, name: "Town" }, { id: 2, name: "Inn" }];
global.$dataMap = { events: [null, { id: 1, name: "Door", x: 4, y: 2, pages: [{ list: [{ code: 201, parameters: [0, 2, 7, 9, 2, 0] }, { code: 0 }] }] },
                              { id: 2, name: "Old man", x: 6, y: 6, pages: [{ list: [{ code: 101, parameters: [] }, { code: 401, parameters: ["Hello"] }, { code: 0 }] }] }] };
function MapEvent(d) { this.d = d; this.x = d.x; this.y = d.y; this._pageIndex = 0; this.started = false; }
MapEvent.prototype.eventId = function() { return this.d.id; };
MapEvent.prototype.event = function() { return this.d; };
MapEvent.prototype.start = function() { this.started = true; };
MapEvent.prototype.unlock = function() {};
const mapEvents = [new MapEvent($dataMap.events[1]), new MapEvent($dataMap.events[2])];
const interp = { _eventId: 2, _index: 1, _list: $dataMap.events[2].pages[0].list, cleared: false,
    isRunning() { return !this.cleared; }, clear() { this.cleared = true; } };
global.$gameMap = { mapId: () => 1, events: () => mapEvents, event: id => mapEvents.find(e => e.eventId() === id),
    isValid: (x, y) => x >= 0 && y >= 0 && x < 20 && y < 15, isPassable: () => true, eventsXyNt: () => [], _interpreter: interp,
    width: () => 20, height: () => 15 };
const player = { x: 1, y: 1, locate(x, y) { this.x = x; this.y = y; }, direction: () => 2, transfer: null,
    reserveTransfer(m, x, y) { this.transfer = [m, x, y]; }, _moveRouteForcing: true };
global.$gamePlayer = player;
player.followers = () => ({ isVisible: () => true });
const selfSw = {};
global.$gameSelfSwitches = { value: k => !!selfSw[k.join()], setValue: (k, v) => { selfSw[k.join()] = v; } };
let reservedCommon = 0;
global.$gameTemp = { reserveCommonEvent: id => { reservedCommon = id; }, clearDestination() {} };
global.$dataCommonEvents = [null, { id: 1, name: "Bath scene" }];
$gameMessage.clear = () => {};

eval(fs.readFileSync(process.argv[2], "utf-8"));
const T = window.GameTLTools;
const ev = (code, opts) => Object.assign({ code, keyCode: 0, ctrlKey: false, shiftKey: false, altKey: false, repeat: false,
    target: { tagName: "BODY" }, preventDefault() {}, stopPropagation() {} }, opts || {});
const key = (code, opts) => (docListeners.keydown || []).forEach(fn => fn(ev(code, opts)));
const keyUp = (code, opts) => (docListeners.keyup || []).forEach(fn => fn(ev(code, opts)));
const out = {};

key("F6"); keyUp("F6"); key("F6"); keyUp("F6");     // F6 twice: x1 -> x2 -> x3
updates = 0; SceneManager.updateScene();
out.speed3_runs_three_updates = T.speed === 3 && updates === 3;
T.speed = 1;

T.god = true;
hero.gainHp(-40);
out.god_blocks_damage = hero.hp === 50;
SceneManager.updateScene();
out.god_refills = hero.hp === 100 && hero.mp === 20;
T.god = false;

T.noclip = true;
out.noclip = Game_Player.prototype.isThrough.call({}) === true;
T.noEncounter = true;
out.no_encounters = Game_Player.prototype.canEncounter.call({}) === false;

T.locks["v2"] = 7;
$gameVariables.setValue(2, 99);
SceneManager.updateScene();
out.lock_restores_value = vars[2] === 7;
delete T.locks["v2"];

T.noclip = false; T.noEncounter = false;

key("F8"); keyUp("F8");                               // F8 opens the panel
const panel = document.body.children.find(c => c.style.cssText && c.style.cssText.includes("position:fixed;top:12px"));
out.panel_opens = !!panel && panel.style.display === "block" && panel.innerHTML.includes("GameTL Tools");
const onTitle = { closest: sel => sel === "[data-drag]" ? {} : null };       // drag the title bar
panel.listeners.mousedown.forEach(fn => fn({ button: 0, target: onTitle, clientX: 420, clientY: 20, preventDefault() {}, stopPropagation() {} }));
let gameBlocked = 0;
const mouse = (ev, x, y, buttons) => docListeners[ev].forEach(fn => fn({ clientX: x, clientY: y, buttons, stopPropagation() { gameBlocked++; } }));
mouse("mousemove", 120, 108, 1); mouse("mouseup", 120, 108, 0);
out.panel_drags = panel.style.left === "104px" && panel.style.top === "100px" && gameBlocked === 2 &&
    JSON.parse(store.GameTLTools).panelPos.x === 104;
mouse("mousemove", 300, 300, 1);                      // released: the panel stays
out.panel_drag_ends = panel.style.left === "104px";
const click = dataset => panel.listeners.click.forEach(fn => fn({ target: { dataset }, stopPropagation() {} }));
click({ tab: "var" });
out.variables_listed = panel.innerHTML.includes("Money owed") && panel.innerHTML.includes("Day");
panel.listeners.change.forEach(fn => fn({ target: { dataset: { var: "1" }, value: "250" }, stopPropagation() {} }));
out.variable_edited = vars[1] === 250;

// hotkeys: bind god mode to Ctrl+G in the Keys tab, then use it
click({ tab: "keys" });
out.keys_tab_lists_actions = panel.innerHTML.includes("God mode on/off") && panel.innerHTML.includes("Walk through walls");
click({ bind: "god" });
key("ControlLeft", { ctrlKey: true });              // a modifier alone waits for the main key
key("KeyG", { ctrlKey: true }); keyUp("KeyG"); keyUp("ControlLeft");
out.bound_ctrl_g = T.keys.god === "Ctrl+KeyG" && panel.innerHTML.includes("Ctrl+G");
key("ControlLeft", { ctrlKey: true }); key("KeyG", { ctrlKey: true }); keyUp("KeyG"); keyUp("ControlLeft");
out.hotkey_toggles_god = T.god === true;
click({ bind: "noclip" }); key("F2"); keyUp("F2");
key("F2"); keyUp("F2");
out.hotkey_toggles_noclip = T.noclip === true;
key("F2", { target: { tagName: "INPUT" } }); keyUp("F2");   // F-keys still work while typing in the panel
out.fkey_works_while_typing = T.noclip === false;
// hold key: fast text while Control is held, not after release
key("ControlLeft", { ctrlKey: true });
const fastWhileHeld = Window_Message.prototype.isTriggered.call({});
keyUp("ControlLeft");
out.hold_key_fast_text = fastWhileHeld === true && Window_Message.prototype.isTriggered.call({}) === false;
// walking speed: player and party step further per frame, buttons and hotkey
click({ tab: "main" });
click({ walk: "2" });
out.walk_x2 = Game_Player.prototype.distancePerFrame.call({}) === 0.125 &&
    Game_Follower.prototype.distancePerFrame.call({}) === 0.125;
click({ tab: "keys" });
click({ bind: "walkUp" }); key("F3"); keyUp("F3");
key("F3"); keyUp("F3");
out.walk_hotkey = T.walk === 3 && Game_Player.prototype.distancePerFrame.call({}) === 0.1875;
// battle: enemies to 1 HP, weak enemies every frame, win the battle (normal death -> the game's own victory)
click({ tab: "main" });
click({ act: "enemyhp1" });
out.no_effect_outside_battle = foes[0].hp === 300 && !victory;
battling = true;
click({ act: "enemyhp1" });
out.enemies_to_one = foes.every(e => e.hp === 1);
foes[0].hp = 250;                                     // an enemy heals
click({ toggle: "weakEnemies" });
SceneManager.updateScene();
out.weak_enemies_each_frame = foes[0].hp === 1;
click({ tab: "keys" });
click({ bind: "winBattle" }); key("F4"); keyUp("F4");
key("F4"); keyUp("F4");
out.win_hotkey_defeats_all = foes.every(e => e.dead && e.collapsed) && victory;
battling = false;
click({ act: "resetkeys" });
out.reset_restores_defaults = T.keys.god === "" && T.keys.panel === "F8" && T.keys.speedUp === "F6";

// hold Ctrl: the game runs at the hold speed, back to normal on release
key("ControlLeft", { ctrlKey: true });
updates = 0; SceneManager.updateScene();
const whileHeld = updates;
keyUp("ControlLeft");
updates = 0; SceneManager.updateScene();
out.hold_ctrl_speeds_up = whileHeld === 3 && updates === 1;
// animations skipped while sped up only
T.anim = "fast";
Game_Battler.prototype.startAnimation.call(foes[0]);
T.speed = 2;
Game_Battler.prototype.startAnimation.call(foes[0]);
T.speed = 1; T.anim = "normal";
out.animations_skipped_when_fast = animations === 1;
// always run, even where the map forbids running
T.dash = true;
out.always_run = Game_Player.prototype.isDashButtonPressed.call({}) === true && Game_Map.prototype.isDashDisabled.call({}) === false;
T.dash = false;
// one-hit kills: any damage defeats an enemy, actors are not affected
const tough = new Enemy(500);
T.god = false;
T.oneHit = true;
tough.gainHp(-3);
hero.hp = 50; hero.gainHp(-3);
T.oneHit = false;
out.one_hit_kills_enemies_only = tough.hp === 0 && hero.hp === 47;
// lose / escape in battle
battling = true;
foes.push(new Enemy(40));
click({ tab: "battle" });
out.battle_tab_lists_enemies = panel.innerHTML.includes("Slime");
click({ act: "lose" });
click({ act: "escape" });
out.lose_and_escape = defeated && aborted && BattleManager._escaped === true;
battling = false;
// unlocks
T.unlockChoice = true; T.unlockEquip = true;
out.unlocks = Window_ChoiceList.prototype.isCommandEnabled.call({}, 0) === true && Game_Actor.prototype.isEquipChangeOk.call({}, 1) === true;
T.unlockChoice = false; T.unlockEquip = false;
out.unlock_off_keeps_game_rule = Window_ChoiceList.prototype.isCommandEnabled.call({}, 0) === false;
// missing files: an empty picture instead of an error, silence instead of a crash
const bad = new Bitmap("img/pictures/gone.png");
T.skipMissing = true;
bad._onError();
let audioOk = true;
try { AudioManager.checkWebAudioError({ _url: "audio/bgm/gone.ogg", isError: () => true }); } catch (e) { audioOk = false; }
T.skipMissing = false;
let audioThrows = false;
try { AudioManager.checkWebAudioError({ _url: "x", isError: () => true }); } catch (e) { audioThrows = true; }
out.missing_files_skipped = bad._loadingState === "loaded" && bad.width === 1 && bad.listeners === 1 && audioOk && audioThrows;
const mkLoader = () => ResourceHandler.createLoader("img/x.png", () => {}, () => { resigned++; });
T.skipMissing = true;
const quietLoader = mkLoader(); quietLoader(); quietLoader(); quietLoader();
T.skipMissing = false;
out.mv_loader_gives_up_quietly = !gameStopped && resigned === 1;
const loudLoader = mkLoader(); loudLoader(); loudLoader(); loudLoader();
out.mv_loader_unchanged_when_off = gameStopped;
// a script error: stops the game normally, skipped with "keep going"
let threwOff = false, threwOn = false;
SceneManager._throwNext = true;
try { SceneManager.updateScene(); } catch (e) { threwOff = true; }
T.keepGoing = true;
SceneManager._throwNext = true;
try { SceneManager.updateScene(); } catch (e) { threwOn = true; }
T.keepGoing = false;
out.keep_going_after_error = threwOff && !threwOn;
// on the map: doors, events, self switches, running event, common events
SceneManager._scene = new Scene_Map();
click({ tab: "tp" });
out.doors_listed = panel.innerHTML.includes("Door") && panel.innerHTML.includes("Inn") && panel.innerHTML.includes("(7,9)");
click({ dest: "0" });
out.door_destination_teleports = JSON.stringify(player.transfer) === "[2,7,9]";
key("F8"); keyUp("F8");
click({ door: "0" });
out.go_to_door_stands_next_to_it = player.x === 4 && player.y === 3;
key("F8"); keyUp("F8");
click({ tab: "ev" });
out.events_listed = panel.innerHTML.includes("Old man") && panel.innerHTML.includes('data-self="2:A"');
panel.listeners.change.forEach(fn => fn({ target: { dataset: { self: "2:B" }, checked: true }, stopPropagation() {} }));
out.self_switch_set = $gameSelfSwitches.value([1, 2, "B"]) === true;
click({ runev: "2" });
out.event_run = mapEvents[1].started === true;
key("F8"); keyUp("F8");
click({ evview: "run" });
out.running_event_shown = panel.innerHTML.includes("Show text") && panel.innerHTML.includes("Hello");
click({ act: "skipcmd" });
out.skip_command = interp._index === 2;
click({ evview: "common" });
click({ common: "1" });
out.common_event_reserved = reservedCommon === 1;
key("F8"); keyUp("F8");
// screens and fixes
click({ tab: "main" });
click({ scene: "Scene_Save" });
out.save_screen_opens_on_map = pushed === Scene_Save;
key("F8"); keyUp("F8");
click({ tab: "fix" });
click({ fix: "stopEvent" });
out.stop_event = interp.cleared === true && player._moveRouteForcing === false;
click({ fix: "title" });
out.go_to_title = wentTo === Scene_Title;
// the actor editor
hero._paramPlus = [0, 0, 0, 0, 0, 0, 0, 0];
hero.addParam = function(i, v) { this._paramPlus[i] += v; };
hero.param = i => 10 + hero._paramPlus[i];
hero.setName = function(n) { this._name = n; };
hero.equipSlots = () => [1]; hero.equips = () => [null];
$dataSystem.equipTypes = ["", "Weapon"];
hero.skills = () => []; hero.states = () => [];
hero.maxLevel = () => 99;
global.DataManager = { isWeapon: () => true };
click({ tab: "party" });
click({ actor: "0" });
out.actor_editor_opens = panel.innerHTML.includes("Stats") && panel.innerHTML.includes("Weapon");
panel.listeners.change.forEach(fn => fn({ target: { dataset: { plus: "2" }, value: "15" }, stopPropagation() {} }));
panel.listeners.change.forEach(fn => fn({ target: { dataset: { a: "name" }, value: "Hiro" }, stopPropagation() {} }));
out.actor_edited = hero._paramPlus[2] === 15 && hero.name() === "Hiro";
// auto-save: every N minutes, only on the map with no event running (MV: the last slot, MZ: the autosave slot)
const saves = [];
DataManager.maxSavefiles = () => 20;
DataManager.saveGame = id => { saves.push(id); return true; };
global.$gameSystem = { onBeforeSave() {}, isAutosaveEnabled: () => true, isSaveEnabled: () => true };
global.Utils = { RPGMAKER_NAME: "MV" };
let busy = true;
$gameMap.isEventRunning = () => busy;
const realNow = Date.now;
let later = 0;
Date.now = () => realNow() + later;
click({ tab: "main" });
click({ autosave: "5" });
later = 6 * 60000;
SceneManager.updateScene();
const whileBusy = saves.length;
busy = false;
SceneManager.updateScene();
SceneManager.updateScene();                           // not again until the next 5 minutes
global.Utils.RPGMAKER_NAME = "MZ";
later = 12 * 60000;
SceneManager.updateScene();
out.autosave = T.autosave === 5 && whileBusy === 0 && JSON.stringify(saves) === "[20,0]";
click({ autosave: "0" });
later = 30 * 60000;
SceneManager.updateScene();
out.autosave_off = saves.length === 2;
Date.now = realNow;
console.log(JSON.stringify(out));
