import UIAbility from "@ohos:app.ability.UIAbility";
export default class EntryAbility extends UIAbility {
  onWindowStageCreate(stage) {
    stage.loadContent("pages/Index", (e) =>
      console.info("MOLIO loaded " + JSON.stringify(e)),
    );
  }
}
